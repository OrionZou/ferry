//! The long-lived process on the remote host that owns the sessions' shells.
//!
//! It listens in `~/.ferry-ssh-worker/run-v<protocol>/` (see [`crate::ipc`]). Each SSH
//! connection runs `ferry-ssh-worker proxy`, which starts the daemon if needed and relays the
//! SSH channel to that socket. The daemon outlives the connections; it exits a while after
//! its last session has ended and nobody is connected.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};

use crate::ipc::{self, Stream};
use crate::output_log::OutputLog;
use crate::protocol::{
    write_frame, AttachRequest, Attached, ClientMessage, DaemonInfo, Request, ServerMessage,
    SessionInfo, MAX_DATA_CHUNK, PROTOCOL_VERSION,
};
use crate::{history, pty};

/// How much output each session keeps for clients that reconnect or attach later.
const OUTPUT_LOG_CAPACITY: usize = 4 << 20;

/// How long the daemon stays without sessions and connections before it exits.
const IDLE_EXIT_AFTER: Duration = Duration::from_secs(60);

/// The most sessions one daemon runs.
const MAX_SESSIONS: usize = 64;

/// How many ended sessions are remembered, and for how long.
const MAX_ENDED_SESSIONS: usize = 32;
const ENDED_SESSION_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);

/// How long a session asked to end gets to do so on a hangup before it is killed.
const HANGUP_GRACE: Duration = Duration::from_secs(3);

/// Where the daemon of this protocol version keeps its socket, lock and log.
pub fn run_dir() -> Result<PathBuf> {
    Ok(home_dir()?
        .join(".ferry-ssh-worker")
        .join(format!("run-v{PROTOCOL_VERSION}")))
}

/// The user's home directory: `$HOME`, or `%USERPROFILE%` on Windows.
pub fn home_dir() -> Result<PathBuf> {
    let variable = if cfg!(windows) { "USERPROFILE" } else { "HOME" };
    std::env::var_os(variable)
        .filter(|home| !home.is_empty())
        .map(PathBuf::from)
        .with_context(|| format!("{variable} is not set"))
}

/// Creates the run directory, readable only by the user. On Windows the user's profile
/// directory, where it is, is already.
pub fn ensure_run_dir(run_dir: &Path) -> Result<()> {
    fs::create_dir_all(run_dir)
        .with_context(|| format!("could not create {}", run_dir.display()))?;
    #[cfg(unix)]
    for dir in [run_dir.parent(), Some(run_dir)].into_iter().flatten() {
        use std::os::unix::fs::PermissionsExt as _;
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

struct Session {
    name: String,
    shell: String,
    terminal: pty::Terminal,
    created: SystemTime,
    state: Mutex<SessionState>,
}

struct SessionState {
    log: OutputLog,
    last_output: SystemTime,
    /// Attached connections and where to send their messages.
    clients: HashMap<u64, Sender<ServerMessage>>,
    /// Input bytes received per client id, for dropping input sent twice.
    input_received: HashMap<String, u64>,
    /// Where the output stood when a client last attached afresh (not resuming). What came
    /// before is the session's earlier work; what follows includes the new terminal's setup.
    fresh_attach_offset: u64,
}

/// A session whose shell has exited, remembered with its output so that it can be listed
/// and started again under its name with its earlier output.
struct EndedSession {
    name: String,
    shell: String,
    created: SystemTime,
    ended: SystemTime,
    code: i32,
    log: OutputLog,
}

struct Daemon {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// Ended sessions, oldest first.
    ended: Mutex<Vec<EndedSession>>,
    connections: AtomicUsize,
    next_connection_id: AtomicU64,
}

/// Runs the daemon in the foreground until it has been idle long enough.
pub fn run() -> Result<()> {
    #[cfg(windows)]
    {
        // The Windows OpenSSH server starts commands in a process group of their own, which
        // turns off Ctrl-C for them and everything they start. Turned on again here, the
        // sessions' shells inherit it, so Ctrl-C typed in a session stops its program.
        // SAFETY: only changes how this process treats Ctrl-C.
        let _ = unsafe { windows::Win32::System::Console::SetConsoleCtrlHandler(None, false) };
    }
    let run_dir = run_dir()?;
    ensure_run_dir(&run_dir)?;
    let listener = ipc::Listener::bind(&run_dir)
        .with_context(|| format!("could not listen in {}", run_dir.display()))?;
    log(&format!("daemon {} listening", std::process::id()));

    let daemon = Arc::new(Daemon {
        sessions: Mutex::new(HashMap::new()),
        ended: Mutex::new(Vec::new()),
        connections: AtomicUsize::new(0),
        next_connection_id: AtomicU64::new(1),
    });

    {
        let daemon = daemon.clone();
        let run_dir = run_dir.clone();
        thread::spawn(move || exit_when_idle(&daemon, &run_dir));
    }

    loop {
        match listener.accept() {
            Ok(mut stream) => {
                let daemon = daemon.clone();
                thread::spawn(move || {
                    if let Err(error) = ipc::authenticate(&mut stream) {
                        log(&format!("connection refused: {error}"));
                        return;
                    }
                    daemon.connections.fetch_add(1, Ordering::SeqCst);
                    if let Err(error) = serve_connection(&daemon, stream) {
                        log(&format!("connection ended: {error:#}"));
                    }
                    daemon.connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(error) => {
                log(&format!("accept failed: {error}"));
                thread::sleep(Duration::from_millis(100));
            }
        }
    }
}

fn exit_when_idle(daemon: &Daemon, run_dir: &Path) {
    let mut idle_since = Instant::now();
    loop {
        thread::sleep(Duration::from_secs(5));
        // Remembered ended sessions keep the daemon running too, until they expire.
        let is_idle = daemon.connections.load(Ordering::SeqCst) == 0
            && daemon.sessions.lock().expect("sessions lock").is_empty()
            && prune_ended(&mut daemon.ended.lock().expect("ended lock")) == 0;
        if !is_idle {
            idle_since = Instant::now();
        } else if idle_since.elapsed() >= IDLE_EXIT_AFTER {
            log("idle, exiting");
            ipc::remove(run_dir);
            std::process::exit(0);
        }
    }
}

fn log(message: &str) {
    eprintln!(
        "[{}] {message}",
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_secs())
            .unwrap_or_default()
    );
}

fn unix_seconds(time: SystemTime) -> u64 {
    time.duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or_default()
}

fn serve_connection(daemon: &Arc<Daemon>, stream: Stream) -> Result<()> {
    let mut reader = stream.try_clone()?;
    let mut writer = stream;
    let hello = match ClientMessage::read_from(&mut reader)? {
        ClientMessage::Hello(hello) => hello,
        other => anyhow::bail!("expected a hello, got {other:?}"),
    };
    if hello.version != PROTOCOL_VERSION {
        let message = format!(
            "protocol version {} is not supported by this daemon ({PROTOCOL_VERSION})",
            hello.version
        );
        write_frame(&mut writer, &ServerMessage::Error(message.clone()).encode())?;
        anyhow::bail!(message);
    }
    match hello.request {
        Request::List => {
            let sessions = list_sessions(daemon);
            write_frame(&mut writer, &ServerMessage::Sessions(sessions).encode())?;
            Ok(())
        }
        Request::Info => {
            let info = DaemonInfo {
                version: env!("CARGO_PKG_VERSION").to_owned(),
                running_sessions: daemon.sessions.lock().expect("sessions lock").len(),
                pid: std::process::id(),
            };
            write_frame(&mut writer, &ServerMessage::Info(info).encode())?;
            Ok(())
        }
        Request::Kill { session } => {
            let message = match kill_session(daemon, &session) {
                Ok(()) => ServerMessage::Sessions(list_sessions(daemon)),
                Err(error) => ServerMessage::Error(format!("{error:#}")),
            };
            write_frame(&mut writer, &message.encode())?;
            Ok(())
        }
        Request::Attach(request) => serve_attach(daemon, request, reader, writer),
        Request::History {
            session,
            max_bytes,
            before_attach,
        } => {
            let found = daemon
                .sessions
                .lock()
                .expect("sessions lock")
                .get(&session)
                .cloned();
            let message = match found {
                Some(session) => {
                    let state = session.state.lock().expect("session lock");
                    let (from, data) = state.log.read_from(0);
                    let earlier = if before_attach {
                        state.fresh_attach_offset.saturating_sub(from) as usize
                    } else {
                        data.len()
                    };
                    let max_bytes = usize::try_from(max_bytes).unwrap_or(usize::MAX);
                    ServerMessage::History(history::clean(
                        &data[..earlier.min(data.len())],
                        max_bytes.min(MAX_DATA_CHUNK * 8),
                    ))
                }
                None => ServerMessage::Error(format!("there is no session named {session:?}")),
            };
            write_frame(&mut writer, &message.encode())?;
            Ok(())
        }
    }
}

/// Forgets ended sessions beyond the limits and returns how many are left.
fn prune_ended(ended: &mut Vec<EndedSession>) -> usize {
    ended.retain(|session| {
        session
            .ended
            .elapsed()
            .is_ok_and(|age| age < ENDED_SESSION_LIFETIME)
    });
    let excess = ended.len().saturating_sub(MAX_ENDED_SESSIONS);
    ended.drain(..excess);
    ended.len()
}

fn list_sessions(daemon: &Daemon) -> Vec<SessionInfo> {
    let mut list: Vec<SessionInfo> = {
        let sessions = daemon.sessions.lock().expect("sessions lock");
        sessions
            .values()
            .map(|session| {
                let state = session.state.lock().expect("session lock");
                SessionInfo {
                    name: session.name.clone(),
                    shell: session.shell.clone(),
                    created_unix: unix_seconds(session.created),
                    last_output_unix: unix_seconds(state.last_output),
                    attached_clients: state.clients.len(),
                    busy: session.terminal.is_busy(),
                    exited: false,
                    exit_code: None,
                    ended_unix: None,
                }
            })
            .collect()
    };
    let mut ended = daemon.ended.lock().expect("ended lock");
    prune_ended(&mut ended);
    list.extend(ended.iter().map(|session| SessionInfo {
        name: session.name.clone(),
        shell: session.shell.clone(),
        created_unix: unix_seconds(session.created),
        last_output_unix: unix_seconds(session.ended),
        attached_clients: 0,
        busy: false,
        exited: true,
        exit_code: Some(session.code),
        ended_unix: Some(unix_seconds(session.ended)),
    }));
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
}

/// Ends a running session: hangs up its shell (which hangs up its jobs), and kills what is
/// left after a grace period. Returns once the session has ended, or when it would not.
fn kill_session(daemon: &Daemon, name: &str) -> Result<()> {
    let session = daemon
        .sessions
        .lock()
        .expect("sessions lock")
        .get(name)
        .cloned();
    let Some(session) = session else {
        let has_ended = daemon
            .ended
            .lock()
            .expect("ended lock")
            .iter()
            .any(|ended| ended.name == name);
        anyhow::ensure!(has_ended, "there is no session named {name:?}");
        return Ok(());
    };
    log(&format!("ending session {name:?}"));
    for force in [false, true] {
        session.terminal.hang_up(force);
        let deadline = Instant::now() + HANGUP_GRACE;
        while Instant::now() < deadline {
            let is_running = daemon
                .sessions
                .lock()
                .expect("sessions lock")
                .values()
                .any(|running| Arc::ptr_eq(running, &session));
            if !is_running {
                return Ok(());
            }
            thread::sleep(Duration::from_millis(50));
        }
    }
    anyhow::bail!("session {name:?} did not end")
}

/// Returns the session named in `request`, starting it if it does not exist.
fn session_for(daemon: &Arc<Daemon>, request: &AttachRequest) -> Result<(Arc<Session>, bool)> {
    let mut sessions = daemon.sessions.lock().expect("sessions lock");
    if let Some(session) = sessions.get(&request.session) {
        return Ok((session.clone(), false));
    }
    // A client resuming after a lost connection must not get a new, empty session under the
    // old name: the session it was attached to has ended.
    anyhow::ensure!(
        request.resume_output_offset.is_none(),
        "session {:?} has ended",
        request.session
    );
    anyhow::ensure!(
        sessions.len() < MAX_SESSIONS,
        "too many sessions ({MAX_SESSIONS})"
    );
    let pty = pty::spawn_login_shell(
        request.cols,
        request.rows,
        &request.env,
        &request.session,
        request.cwd.as_deref(),
    )
    .context("could not start the shell")?;
    let reader = pty.output;
    // A session started again under the name of an ended one carries on from its output.
    let mut log_start = OutputLog::new(OUTPUT_LOG_CAPACITY);
    {
        let mut ended = daemon.ended.lock().expect("ended lock");
        if let Some(index) = ended.iter().position(|ended| ended.name == request.session) {
            let previous = ended.remove(index);
            let (_, output) = previous.log.read_from(0);
            log_start.push(&output);
            log_start.push(b"\r\n[ferry-ssh-worker] session started again\r\n");
        }
    }
    if pty.missing_cwd {
        let is_chinese = request.env.iter().any(|(key, value)| {
            matches!(key.as_str(), "LANG" | "LC_ALL") && value.starts_with("zh")
        });
        let cwd = request.cwd.as_deref().unwrap_or_default();
        let notice = if is_chinese {
            format!("[ferry-ssh-worker] 目录 {cwd} 不存在，已从主目录开始。\r\n")
        } else {
            format!("[ferry-ssh-worker] {cwd} does not exist; starting in the home directory.\r\n")
        };
        log_start.push(notice.as_bytes());
    }
    let session = Arc::new(Session {
        name: request.session.clone(),
        shell: pty.shell,
        terminal: pty.terminal,
        created: SystemTime::now(),
        state: Mutex::new(SessionState {
            log: log_start,
            last_output: SystemTime::now(),
            clients: HashMap::new(),
            input_received: HashMap::new(),
            fresh_attach_offset: 0,
        }),
    });
    sessions.insert(request.session.clone(), session.clone());
    log(&format!(
        "session {:?} started ({}, pid {})",
        session.name,
        session.shell,
        session.terminal.shell_pid()
    ));

    let pumped = session.clone();
    thread::spawn(move || pump_output(&pumped, reader));
    let daemon = daemon.clone();
    let waited = session.clone();
    let process = pty.process;
    thread::spawn(move || wait_for_exit(&daemon, &waited, process));
    Ok((session, true))
}

/// Copies the shell's output into the session's log and to every attached client until the
/// terminal is closed.
fn pump_output(session: &Session, mut reader: File) {
    let mut buffer = vec![0u8; MAX_DATA_CHUNK];
    loop {
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                let data = &buffer[..n];
                let mut state = session.state.lock().expect("session lock");
                let offset = state.log.end();
                state.log.push(data);
                state.last_output = SystemTime::now();
                let message = ServerMessage::Output {
                    offset,
                    data: data.to_vec(),
                };
                state
                    .clients
                    .retain(|_, client| client.send(message.clone()).is_ok());
            }
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            // Linux reports EIO once the shell and everything it started have closed the
            // terminal; Windows reports a broken pipe once the pseudo console is closed.
            Err(_) => break,
        }
    }
}

/// Waits for the shell to exit, then ends the session: it is remembered with its output, and
/// its clients are told. This does not wait for programs the shell left running in the
/// background, which may keep the terminal open.
fn wait_for_exit(daemon: &Daemon, session: &Arc<Session>, process: pty::ShellProcess) {
    let code = process.wait();
    // Let the last output arrive.
    thread::sleep(Duration::from_millis(200));
    session.terminal.close();
    log(&format!("session {:?} ended with {code}", session.name));
    let log = {
        let mut state = session.state.lock().expect("session lock");
        for client in state.clients.values() {
            let _ = client.send(ServerMessage::Exited { code });
        }
        state.clients.clear();
        std::mem::replace(&mut state.log, OutputLog::new(0))
    };
    let mut ended = daemon.ended.lock().expect("ended lock");
    ended.retain(|other| other.name != session.name);
    ended.push(EndedSession {
        name: session.name.clone(),
        shell: session.shell.clone(),
        created: session.created,
        ended: SystemTime::now(),
        code,
        log,
    });
    prune_ended(&mut ended);
    drop(ended);
    daemon
        .sessions
        .lock()
        .expect("sessions lock")
        .retain(|_, other| !Arc::ptr_eq(other, session));
}

fn serve_attach(
    daemon: &Arc<Daemon>,
    request: AttachRequest,
    mut reader: Stream,
    writer: Stream,
) -> Result<()> {
    let (session, created) = match session_for(daemon, &request) {
        Ok(found) => found,
        Err(error) => {
            let mut writer = writer;
            write_frame(
                &mut writer,
                &ServerMessage::Error(format!("{error:#}")).encode(),
            )?;
            return Err(error);
        }
    };
    let connection_id = daemon.next_connection_id.fetch_add(1, Ordering::SeqCst);
    let (sender, receiver) = mpsc::channel::<ServerMessage>();

    // The writer thread owns the socket's write half.
    let writer_thread = thread::spawn(move || {
        let mut writer = writer;
        for message in receiver {
            let is_exit = matches!(message, ServerMessage::Exited { .. });
            if write_frame(&mut writer, &message.encode()).is_err() || is_exit {
                break;
            }
        }
        let _ = writer.shutdown(std::net::Shutdown::Both);
    });

    let busy = session.terminal.is_busy();
    {
        // Replaying and registering under one lock, so no output falls in between.
        let mut state = session.state.lock().expect("session lock");
        let wanted = match request.resume_output_offset {
            Some(offset) => offset,
            None => state.log.end().saturating_sub(request.history_bytes),
        };
        let (from, data) = state.log.read_from(wanted);
        if request.resume_output_offset.is_none() {
            state.fresh_attach_offset = state.log.end();
        }
        let input_received = state
            .input_received
            .get(&request.client_id)
            .copied()
            .unwrap_or(0);
        let _ = sender.send(ServerMessage::Attached(Attached {
            created,
            output_offset: from,
            truncated: from > wanted,
            input_received,
            shell: session.shell.clone(),
            busy,
        }));
        for (index, chunk) in data.chunks(MAX_DATA_CHUNK).enumerate() {
            let _ = sender.send(ServerMessage::Output {
                offset: from + (index * MAX_DATA_CHUNK) as u64,
                data: chunk.to_vec(),
            });
        }
        state.clients.insert(connection_id, sender.clone());
    }

    // The most recently attached client decides the size. A full-screen program in a session
    // attached afresh is made to redraw by changing the size briefly.
    let is_fresh = request.resume_output_offset.is_none();
    if !created && is_fresh && busy && request.rows > 1 {
        session.terminal.resize(request.cols, request.rows - 1);
        thread::sleep(Duration::from_millis(30));
    }
    session.terminal.resize(request.cols, request.rows);

    let result = read_client_input(&session, &request.client_id, &sender, &mut reader);

    session
        .state
        .lock()
        .expect("session lock")
        .clients
        .remove(&connection_id);
    drop(sender);
    let _ = writer_thread.join();
    result
}

fn read_client_input(
    session: &Session,
    client_id: &str,
    sender: &Sender<ServerMessage>,
    reader: &mut Stream,
) -> Result<()> {
    loop {
        let message = match ClientMessage::read_from(reader) {
            Ok(message) => message,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        match message {
            ClientMessage::Input { offset, data } => {
                let received = {
                    let state = session.state.lock().expect("session lock");
                    state.input_received.get(client_id).copied().unwrap_or(0)
                };
                // Input sent again after a reconnect starts before what was received.
                let skip = received.saturating_sub(offset) as usize;
                if skip < data.len() {
                    session.terminal.write_input(&data[skip..])?;
                }
                let received = received.max(offset + data.len() as u64);
                session
                    .state
                    .lock()
                    .expect("session lock")
                    .input_received
                    .insert(client_id.to_owned(), received);
                let _ = sender.send(ServerMessage::InputAck { received });
            }
            ClientMessage::Resize { cols, rows } => {
                if session.terminal.size() != Some((cols, rows)) {
                    session.terminal.resize(cols, rows);
                }
            }
            ClientMessage::Ping => {
                let _ = sender.send(ServerMessage::Pong);
            }
            ClientMessage::Hello(_) => anyhow::bail!("unexpected second hello"),
        }
    }
}
