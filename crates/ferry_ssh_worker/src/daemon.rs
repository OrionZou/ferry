//! The long-lived process on the remote host that owns the sessions' shells.
//!
//! It listens on a Unix socket in `~/.ferry-ssh-worker/run-v<protocol>/`. Each SSH
//! connection runs `ferry-ssh-worker proxy`, which starts the daemon if needed and relays the
//! SSH channel to that socket. The daemon outlives the connections; it exits a while after
//! its last session has ended and nobody is connected.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};

use crate::output_log::OutputLog;
use crate::protocol::{
    write_frame, AttachRequest, Attached, ClientMessage, Request, ServerMessage, SessionInfo,
    MAX_DATA_CHUNK, PROTOCOL_VERSION,
};
use crate::{history, pty};

/// How much output each session keeps for clients that reconnect or attach later.
const OUTPUT_LOG_CAPACITY: usize = 4 << 20;

/// How long the daemon stays without sessions and connections before it exits.
const IDLE_EXIT_AFTER: Duration = Duration::from_secs(60);

/// The most sessions one daemon runs.
const MAX_SESSIONS: usize = 64;

/// Where the daemon of this protocol version keeps its socket, lock and log.
pub fn run_dir() -> Result<PathBuf> {
    let home = std::env::var_os("HOME").context("HOME is not set")?;
    Ok(PathBuf::from(home)
        .join(".ferry-ssh-worker")
        .join(format!("run-v{PROTOCOL_VERSION}")))
}

pub fn socket_path(run_dir: &Path) -> PathBuf {
    run_dir.join("daemon.sock")
}

/// Creates the run directory, readable only by the user.
pub fn ensure_run_dir(run_dir: &Path) -> Result<()> {
    fs::create_dir_all(run_dir)
        .with_context(|| format!("could not create {}", run_dir.display()))?;
    for dir in [run_dir.parent(), Some(run_dir)].into_iter().flatten() {
        fs::set_permissions(dir, fs::Permissions::from_mode(0o700))?;
    }
    Ok(())
}

struct Session {
    name: String,
    shell: String,
    shell_pid: u32,
    master: File,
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

struct Daemon {
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    connections: AtomicUsize,
    next_connection_id: AtomicU64,
}

/// Runs the daemon in the foreground until it has been idle long enough.
pub fn run() -> Result<()> {
    let run_dir = run_dir()?;
    ensure_run_dir(&run_dir)?;
    let socket = socket_path(&run_dir);
    let _ = fs::remove_file(&socket);
    let listener = UnixListener::bind(&socket)
        .with_context(|| format!("could not bind {}", socket.display()))?;
    fs::set_permissions(&socket, fs::Permissions::from_mode(0o600))?;
    log(&format!("daemon {} listening", std::process::id()));

    let daemon = Arc::new(Daemon {
        sessions: Mutex::new(HashMap::new()),
        connections: AtomicUsize::new(0),
        next_connection_id: AtomicU64::new(1),
    });

    {
        let daemon = daemon.clone();
        let socket = socket.clone();
        thread::spawn(move || exit_when_idle(&daemon, &socket));
    }

    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let daemon = daemon.clone();
                thread::spawn(move || {
                    daemon.connections.fetch_add(1, Ordering::SeqCst);
                    if let Err(error) = serve_connection(&daemon, stream) {
                        log(&format!("connection ended: {error:#}"));
                    }
                    daemon.connections.fetch_sub(1, Ordering::SeqCst);
                });
            }
            Err(error) => log(&format!("accept failed: {error}")),
        }
    }
    Ok(())
}

fn exit_when_idle(daemon: &Daemon, socket: &Path) {
    let mut idle_since = Instant::now();
    loop {
        thread::sleep(Duration::from_secs(5));
        let is_idle = daemon.connections.load(Ordering::SeqCst) == 0
            && daemon.sessions.lock().expect("sessions lock").is_empty();
        if !is_idle {
            idle_since = Instant::now();
        } else if idle_since.elapsed() >= IDLE_EXIT_AFTER {
            log("idle, exiting");
            let _ = fs::remove_file(socket);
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

fn serve_connection(daemon: &Arc<Daemon>, stream: UnixStream) -> Result<()> {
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

fn list_sessions(daemon: &Daemon) -> Vec<SessionInfo> {
    let sessions = daemon.sessions.lock().expect("sessions lock");
    let mut list: Vec<SessionInfo> = sessions
        .values()
        .map(|session| {
            let state = session.state.lock().expect("session lock");
            SessionInfo {
                name: session.name.clone(),
                shell: session.shell.clone(),
                created_unix: unix_seconds(session.created),
                last_output_unix: unix_seconds(state.last_output),
                attached_clients: state.clients.len(),
                busy: pty::is_busy(&session.master, session.shell_pid),
            }
        })
        .collect();
    list.sort_by(|a, b| a.name.cmp(&b.name));
    list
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
    let pty = pty::spawn_login_shell(request.cols, request.rows, &request.env, &request.session)
        .context("could not start the shell")?;
    let reader = pty.master.try_clone()?;
    let session = Arc::new(Session {
        name: request.session.clone(),
        shell: pty.shell,
        shell_pid: pty.child.id(),
        master: pty.master,
        created: SystemTime::now(),
        state: Mutex::new(SessionState {
            log: OutputLog::new(OUTPUT_LOG_CAPACITY),
            last_output: SystemTime::now(),
            clients: HashMap::new(),
            input_received: HashMap::new(),
            fresh_attach_offset: 0,
        }),
    });
    sessions.insert(request.session.clone(), session.clone());
    log(&format!(
        "session {:?} started ({}, pid {})",
        session.name, session.shell, session.shell_pid
    ));

    let daemon = daemon.clone();
    let pumped = session.clone();
    let child = pty.child;
    thread::spawn(move || pump_output(&daemon, &pumped, reader, child));
    Ok((session, true))
}

/// Copies the shell's output into the session's log and to every attached client until the
/// shell exits, then ends the session.
fn pump_output(
    daemon: &Daemon,
    session: &Arc<Session>,
    mut reader: File,
    mut child: std::process::Child,
) {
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
            // terminal.
            Err(_) => break,
        }
    }
    let code = child
        .wait()
        .ok()
        .and_then(|status| status.code())
        .unwrap_or(-1);
    log(&format!("session {:?} ended with {code}", session.name));
    daemon
        .sessions
        .lock()
        .expect("sessions lock")
        .retain(|_, other| !Arc::ptr_eq(other, session));
    let mut state = session.state.lock().expect("session lock");
    for client in state.clients.values() {
        let _ = client.send(ServerMessage::Exited { code });
    }
    state.clients.clear();
}

fn serve_attach(
    daemon: &Arc<Daemon>,
    request: AttachRequest,
    mut reader: UnixStream,
    writer: UnixStream,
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

    let busy = pty::is_busy(&session.master, session.shell_pid);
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
        pty::resize(&session.master, request.cols, request.rows - 1);
        thread::sleep(Duration::from_millis(30));
    }
    pty::resize(&session.master, request.cols, request.rows);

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
    reader: &mut UnixStream,
) -> Result<()> {
    let mut master = &session.master;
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
                    master.write_all(&data[skip..])?;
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
                if pty::size(&session.master) != Some((cols, rows)) {
                    pty::resize(&session.master, cols, rows);
                }
            }
            ClientMessage::Ping => {
                let _ = sender.send(ServerMessage::Pong);
            }
            ClientMessage::Hello(_) => anyhow::bail!("unexpected second hello"),
        }
    }
}
