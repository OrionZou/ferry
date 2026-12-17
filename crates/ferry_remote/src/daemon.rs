//! The long-lived process on the remote host that owns the sessions' shells.
//!
//! It listens in `~/.ferry-remote/run-v<protocol>/` (see [`crate::ipc`]). Each SSH
//! connection runs `ferry-remote proxy`, which starts the daemon if needed and relays the
//! SSH channel to that socket. The daemon outlives the connections; it exits a while after
//! its last session has ended and nobody is connected.

use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{Context as _, Result};
use base64::Engine as _;

use crate::config::Config;
use crate::ipc::{self, Stream};
use crate::output_log::OutputLog;
use crate::protocol::{
    feature, write_frame, AttachRequest, Attached, ClientMessage, DaemonInfo, IntegrationReplay,
    Request, ServerMessage, SessionInfo, MAX_DATA_CHUNK, PROTOCOL_VERSION,
};
use crate::terminal::AltScreenTracker;
use crate::{config, datagram, history, integration, pty, skip, udp_server};

/// How long the daemon stays without sessions and connections before it exits.
const IDLE_EXIT_AFTER: Duration = Duration::from_secs(60);

/// How often the daemon clears out the outbox (see [`crate::outbox::prune`]).
const OUTBOX_PRUNE_EVERY: Duration = Duration::from_secs(600);

/// How many ended sessions are remembered, and for how long.
const MAX_ENDED_SESSIONS: usize = 32;
const ENDED_SESSION_LIFETIME: Duration = Duration::from_secs(7 * 24 * 3600);

/// How long a session asked to end gets to do so on a hangup before it is killed.
const HANGUP_GRACE: Duration = Duration::from_secs(3);

/// Output that follows input by this long counts as produced after it (see
/// [`datagram::EchoAck`]); an echo typically comes much sooner.
pub(crate) const ECHO_DELAY: Duration = Duration::from_millis(50);

/// The least unacknowledged output a client with flow control may have on the way over SSH.
const MIN_STREAM_WINDOW: u64 = 32 << 10;

/// The window is the output delivered in this long, so that it keeps up with the link while
/// little is left waiting in buffers when the user presses Ctrl-C.
const STREAM_WINDOW_TIME: Duration = Duration::from_millis(500);

/// A UDP client counts as attached while heard from this recently.
const UDP_ATTACHED_WITHIN_MS: u32 = 30_000;

/// A client heard from this recently that is this far behind holds the session's programs
/// back, as SSH would: they wait to print more until it catches up, rather than their output
/// being dropped from the log before it is sent. A client that is not heard from does not.
const THROTTLE_LIVE_WITHIN_MS: u32 = 5_000;
const THROTTLE_BEHIND: u64 = 1 << 20;
/// Where the daemon of this protocol version keeps its socket, lock and log.
pub fn run_dir() -> Result<PathBuf> {
    Ok(home_dir()?
        .join(".ferry-remote")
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

pub(crate) struct Session {
    name: String,
    shell: String,
    terminal: pty::Terminal,
    created: SystemTime,
    state: Mutex<SessionState>,
    /// Input bytes received per client id, for dropping input sent twice. Held while input is
    /// written, so that input arriving over SSH and UDP at once is written once.
    input_received: Mutex<HashMap<String, u64>>,
    /// Signalled when a client acknowledges output, for a held-back session to go on.
    progress: Condvar,
    /// When the user last pressed Ctrl-C (or the like), in [`datagram::now_ms`] time; 0 for
    /// never. Programs are not held back for a while after, so that they can stop.
    interrupted_ms: AtomicU32,
    /// The terminal size each client last reported, by client id.
    client_sizes: Mutex<ClientSizes>,
}

/// The terminal sizes of a session's clients. A session has one size, so the client that
/// resized or typed last decides it, as tmux's `window-size latest` does: when the same session
/// is open on two devices, the one being used gets its own size back as soon as it is typed
/// into, rather than keeping the output laid out for the other one's width.
#[derive(Debug, Default)]
pub(crate) struct ClientSizes {
    sizes: HashMap<String, (u16, u16)>,
}

impl ClientSizes {
    /// Notes that `client_id` reported `size`; returns the size to set, if it is usable.
    pub(crate) fn reported(&mut self, client_id: &str, size: (u16, u16)) -> Option<(u16, u16)> {
        if size.0 == 0 || size.1 == 0 {
            return None;
        }
        self.sizes.insert(client_id.to_owned(), size);
        Some(size)
    }

    /// The size to set because `client_id` typed, when it differs from `current`.
    pub(crate) fn typed(&self, client_id: &str, current: Option<(u16, u16)>) -> Option<(u16, u16)> {
        self.sizes
            .get(client_id)
            .copied()
            .filter(|size| Some(*size) != current)
    }
}

pub(crate) struct SessionState {
    pub(crate) log: OutputLog,
    /// For a shell started with Ferry's integration, its id and what is known of it.
    integration: Option<(u64, integration::Tracker)>,
    last_output: SystemTime,
    /// Attached clients, woken when there is output.
    clients: HashMap<u64, Subscriber>,
    /// Where the output stood when a client last attached afresh (not resuming). What came
    /// before is the session's earlier work; what follows includes the new terminal's setup.
    fresh_attach_offset: u64,
    /// The shell's exit code, once it has exited.
    pub(crate) exit_code: Option<i32>,
    /// Since when no client has been attached, as last checked (see [`reclaim_detached`]).
    detached_since: Option<SystemTime>,
    /// The session is being ended for having had no client attached for too long.
    reclaiming: bool,
}

/// What wakes an attached client's sender.
#[derive(Clone, Copy, Debug)]
pub(crate) enum Wake {
    /// There is new output in the log.
    Output,
    Exited(i32),
    /// Files wait in the outbox for the client (see [`crate::outbox`]).
    Outbox,
}

/// An attached client: its sender reads the output from the session's log when woken.
pub(crate) struct Subscriber {
    /// Wakes the sender; returns false once it is gone.
    pub(crate) notify: Box<dyn Fn(Wake) -> bool + Send>,
    /// For UDP clients, when they were last heard from (in [`datagram::now_ms`] time). They
    /// do not say when they go away, so they count as attached only while heard from.
    pub(crate) last_heard_ms: Option<Arc<AtomicU32>>,
    /// How much output the client has acknowledged, for clients that do.
    pub(crate) acked: Option<Arc<AtomicU64>>,
    /// The device id of a client that receives files ([`feature::INBOX`]).
    pub(crate) receiver: Option<String>,
}

impl Subscriber {
    fn heard_within(&self, millis: u32) -> bool {
        self.last_heard_ms.as_ref().is_none_or(|heard| {
            datagram::now_ms().wrapping_sub(heard.load(Ordering::Relaxed)) < millis
        })
    }

    /// Whether the client is so far behind `end` that the session should wait for it.
    fn holds_back(&self, end: u64) -> bool {
        self.acked.as_ref().is_some_and(|acked| {
            end.saturating_sub(acked.load(Ordering::Relaxed)) > THROTTLE_BEHIND
                && self.heard_within(THROTTLE_LIVE_WITHIN_MS)
        })
    }
}

impl Session {
    pub(crate) fn state(&self) -> MutexGuard<'_, SessionState> {
        self.state.lock().expect("session lock")
    }

    pub(crate) fn subscribe(&self, id: u64, subscriber: Subscriber) {
        self.state().clients.insert(id, subscriber);
    }

    pub(crate) fn unsubscribe(&self, id: u64) {
        self.state().clients.remove(&id);
    }

    /// How many input bytes of `client_id` the session has received.
    pub(crate) fn input_received(&self, client_id: &str) -> u64 {
        self.input_received
            .lock()
            .expect("input lock")
            .get(client_id)
            .copied()
            .unwrap_or(0)
    }

    /// Types input of `client_id` that starts at `offset`, leaving out what was received
    /// before. Returns how much input of the client has been received, and the bytes that
    /// were new.
    pub(crate) fn write_input<'a>(
        &self,
        client_id: &str,
        offset: u64,
        data: &'a [u8],
    ) -> io::Result<(u64, &'a [u8])> {
        let mut received = self.input_received.lock().expect("input lock");
        let total = received.entry(client_id.to_owned()).or_insert(0);
        if offset > *total {
            // A gap: the input before it was lost. Never happens with the clients' resending.
            return Ok((*total, &[]));
        }
        let skip = (*total - offset) as usize;
        if skip >= data.len() {
            return Ok((*total, &[]));
        }
        let fresh = &data[skip..];
        // The program gets the typing client's size before its input.
        let size = self.sizes().typed(client_id, self.terminal.size());
        if let Some((cols, rows)) = size {
            self.terminal.resize(cols, rows);
        }
        if skip::is_interrupt(fresh) {
            self.interrupted_ms
                .store(datagram::now_ms().max(1), Ordering::Relaxed);
            self.progress.notify_all();
        }
        self.terminal.write_input(fresh)?;
        *total += fresh.len() as u64;
        Ok((*total, fresh))
    }

    /// Tells a held-back session that a client acknowledged output.
    pub(crate) fn note_progress(&self) {
        self.progress.notify_all();
    }

    fn recently_interrupted(&self) -> bool {
        let at = self.interrupted_ms.load(Ordering::Relaxed);
        at != 0 && datagram::now_ms().wrapping_sub(at) < skip::SKIP_WINDOW.as_millis() as u32
    }

    fn sizes(&self) -> MutexGuard<'_, ClientSizes> {
        self.client_sizes.lock().expect("sizes lock")
    }

    /// Takes the size `client_id` reported.
    pub(crate) fn resize(&self, client_id: &str, cols: u16, rows: u16) {
        let size = self.sizes().reported(client_id, (cols, rows));
        if let Some((cols, rows)) = size.filter(|size| self.terminal.size() != Some(*size)) {
            self.terminal.resize(cols, rows);
        }
    }

    /// Makes a full-screen program draw itself again, by changing the size briefly.
    pub(crate) fn redraw(&self) {
        if let Some((cols, rows)) = self.terminal.size() {
            if rows > 1 {
                self.terminal.resize(cols, rows - 1);
                thread::sleep(Duration::from_millis(30));
                self.terminal.resize(cols, rows);
            }
        }
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.terminal.is_busy()
    }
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
    /// The settings the daemon started with (see [`crate::config`]).
    config: Config,
    /// Masks secrets in the sessions' kept output, unless the settings turn it off.
    redactor: Option<Arc<secret_redact::Redactor>>,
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
    crate::trace::init(
        &run_dir.join("trace.log"),
        std::env::var_os("FERRY_REMOTE_TRACE").is_some() || run_dir.join("trace").exists(),
    );
    let listener = ipc::Listener::bind(&run_dir)
        .with_context(|| format!("could not listen in {}", run_dir.display()))?;
    log(&format!("daemon {} listening", std::process::id()));
    let (config, warnings) = config::load();
    for warning in warnings {
        log(&format!("{}: {warning}", config::FILE_NAME));
    }
    log(&format!("settings: {config:?}"));

    let redactor = config
        .redact_output
        .then(|| Arc::new(secret_redact::Redactor::builtin()));
    let daemon = Arc::new(Daemon {
        config,
        redactor,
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
                    crate::trace!("D connection accepted");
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

fn exit_when_idle(daemon: &Arc<Daemon>, run_dir: &Path) {
    let mut idle_since = Instant::now();
    let mut pruned_at = Instant::now();
    loop {
        thread::sleep(Duration::from_secs(5));
        reclaim_detached(daemon);
        if pruned_at.elapsed() >= OUTBOX_PRUNE_EVERY {
            pruned_at = Instant::now();
            crate::outbox::prune_host();
        }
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

/// Notes when sessions lost their last client, and ends those that have had none for longer
/// than the settings allow.
fn reclaim_detached(daemon: &Arc<Daemon>) {
    let limit = daemon.config.reclaim_after();
    let now = SystemTime::now();
    let sessions: Vec<Arc<Session>> = daemon
        .sessions
        .lock()
        .expect("sessions lock")
        .values()
        .cloned()
        .collect();
    for session in sessions {
        let expired = {
            let mut state = session.state();
            let attached = state
                .clients
                .values()
                .any(|client| client.heard_within(UDP_ATTACHED_WITHIN_MS));
            if attached {
                state.detached_since = None;
                false
            } else {
                let since = *state.detached_since.get_or_insert(now);
                let expired = !state.reclaiming
                    && limit.is_some_and(|limit| {
                        now.duration_since(since).is_ok_and(|idle| idle >= limit)
                    });
                if expired {
                    state.reclaiming = true;
                    let hours = daemon.config.reclaim_detached_after_hours;
                    state.log.push(
                        format!(
                            "\r\n[ferry-remote] Ended after {hours} h with no client attached.\r\n"
                        )
                        .as_bytes(),
                    );
                }
                expired
            }
        };
        if expired {
            let daemon = daemon.clone();
            let name = session.name.clone();
            thread::spawn(move || {
                log(&format!(
                    "session {name:?} had no client attached for too long"
                ));
                if let Err(error) = kill_session(&daemon, &name) {
                    log(&format!("{error:#}"));
                }
            });
        }
    }
}

pub(crate) fn log(message: &str) {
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
    crate::trace!("D hello {:?}", std::mem::discriminant(&hello.request));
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
                config: Some(Box::new(daemon.config.clone())),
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
        Request::Receivers { session } => {
            let devices = receivers(daemon, session.as_deref());
            write_frame(&mut writer, &ServerMessage::Receivers(devices).encode())?;
            Ok(())
        }
        Request::OutboxChanged { devices } => {
            let told = tell_receivers(daemon, &devices);
            write_frame(&mut writer, &ServerMessage::Receivers(told).encode())?;
            Ok(())
        }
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
                    // The output is copied and the session's lock let go before cleaning
                    // it, so that the session's output and other requests are not held up
                    // meanwhile.
                    let (from, data, fresh_attach_offset) = {
                        let state = session.state.lock().expect("session lock");
                        let (from, data) = state.log.read_from(0);
                        (from, data, state.fresh_attach_offset)
                    };
                    let earlier = if before_attach {
                        fresh_attach_offset.saturating_sub(from) as usize
                    } else {
                        data.len()
                    };
                    let max_bytes = usize::try_from(max_bytes)
                        .unwrap_or(usize::MAX)
                        .min(MAX_DATA_CHUNK * 8);
                    let earlier = &data[..earlier.min(data.len())];
                    if cfg!(windows) {
                        // A Windows pseudo console draws on the screen by position, which
                        // printed again would be garbled: it is drawn on a model of the
                        // screen first, and its text shown.
                        let (cols, rows) = session.terminal.size().unwrap_or((120, 30));
                        let text =
                            history::render_drawn(&history::clean(earlier, usize::MAX), cols, rows);
                        ServerMessage::History(history::clean(&text, max_bytes))
                    } else {
                        ServerMessage::History(history::clean(earlier, max_bytes))
                    }
                }
                None => ServerMessage::Error(format!("there is no session named {session:?}")),
            };
            write_frame(&mut writer, &message.encode())?;
            Ok(())
        }
    }
}

fn sessions_named(daemon: &Daemon, name: Option<&str>) -> Vec<Arc<Session>> {
    daemon
        .sessions
        .lock()
        .expect("sessions lock")
        .values()
        .filter(|session| name.is_none_or(|name| session.name == name))
        .cloned()
        .collect()
}

/// The devices of the attached clients of `session` (of any session for `None`) that receive
/// files.
fn receivers(daemon: &Daemon, session: Option<&str>) -> Vec<String> {
    let mut devices = Vec::new();
    for session in sessions_named(daemon, session) {
        let state = session.state();
        for client in state.clients.values() {
            if let Some(device) = &client.receiver {
                if client.heard_within(UDP_ATTACHED_WITHIN_MS) && !devices.contains(device) {
                    devices.push(device.clone());
                }
            }
        }
    }
    devices
}

/// Tells the attached clients of `devices` that files wait for them; returns the devices told.
fn tell_receivers(daemon: &Daemon, devices: &[String]) -> Vec<String> {
    let mut told = Vec::new();
    for session in sessions_named(daemon, None) {
        let state = session.state();
        for client in state.clients.values() {
            let Some(device) = &client.receiver else {
                continue;
            };
            if devices.contains(device)
                && client.heard_within(UDP_ATTACHED_WITHIN_MS)
                && (client.notify)(Wake::Outbox)
                && !told.contains(device)
            {
                told.push(device.clone());
            }
        }
    }
    told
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
    let reclaim_after = daemon.config.reclaim_after();
    // The sessions are looked at after letting go of the lock on all of them, so that one
    // whose lock is held a while holds up only the listing, not every other request.
    let sessions: Vec<_> = daemon
        .sessions
        .lock()
        .expect("sessions lock")
        .values()
        .cloned()
        .collect();
    let mut list: Vec<SessionInfo> = {
        sessions
            .iter()
            .map(|session| {
                let state = session.state.lock().expect("session lock");
                SessionInfo {
                    name: session.name.clone(),
                    shell: session.shell.clone(),
                    created_unix: unix_seconds(session.created),
                    last_output_unix: unix_seconds(state.last_output),
                    attached_clients: state
                        .clients
                        .values()
                        .filter(|client| client.heard_within(UDP_ATTACHED_WITHIN_MS))
                        .count(),
                    busy: session.terminal.is_busy(),
                    exited: false,
                    exit_code: None,
                    ended_unix: None,
                    integrated: state.integration.is_some(),
                    reclaim_at_unix: state
                        .detached_since
                        .zip(reclaim_after)
                        .map(|(since, after)| unix_seconds(since + after)),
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
        integrated: false,
        reclaim_at_unix: None,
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
    let max_sessions = daemon.config.max_sessions;
    anyhow::ensure!(
        sessions.len() < max_sessions,
        "too many sessions ({max_sessions})"
    );
    // A Ferry gets a shell with its integration loaded from the start.
    let shell =
        integration::Shell::of(&pty::login_shell()).filter(|shell| shell.is_supported_here());
    let integration = shell
        .filter(|_| {
            request
                .features
                .iter()
                .any(|name| name == feature::INTEGRATION)
        })
        .and_then(|shell| {
            let startup = run_dir().and_then(|dir| {
                integration::write_startup(shell, &dir).context("could not write the integration")
            });
            match startup {
                Ok(startup) => Some((startup, integration::new_session_id())),
                Err(error) => {
                    log(&format!("{error:#}"));
                    None
                }
            }
        });
    let pty = pty::spawn_login_shell(
        request.cols,
        request.rows,
        &request.env,
        &request.session,
        request.cwd.as_deref(),
        integration.as_ref().map(|(rc, id)| (rc.as_path(), *id)),
    )
    .context("could not start the shell")?;
    let reader = pty.output;
    // A session started again under the name of an ended one carries on from its output.
    let mut log_start =
        OutputLog::new(daemon.config.output_log_bytes()).with_redactor(daemon.redactor.clone());
    {
        let mut ended = daemon.ended.lock().expect("ended lock");
        if let Some(index) = ended.iter().position(|ended| ended.name == request.session) {
            let previous = ended.remove(index);
            let (_, output) = previous.log.read_from(0);
            log_start.push(&output);
            log_start.push(b"\r\n[ferry-remote] session started again\r\n");
        }
    }
    if pty.missing_cwd {
        let is_chinese = request.env.iter().any(|(key, value)| {
            matches!(key.as_str(), "LANG" | "LC_ALL") && value.starts_with("zh")
        });
        let cwd = request.cwd.as_deref().unwrap_or_default();
        let notice = if is_chinese {
            format!("[ferry-remote] 目录 {cwd} 不存在，已从主目录开始。\r\n")
        } else {
            format!("[ferry-remote] {cwd} does not exist; starting in the home directory.\r\n")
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
            integration: integration.map(|(_, id)| (id, integration::Tracker::default())),
            last_output: SystemTime::now(),
            clients: HashMap::new(),
            fresh_attach_offset: 0,
            exit_code: None,
            detached_since: None,
            reclaiming: false,
        }),
        input_received: Mutex::new(HashMap::new()),
        client_sizes: Mutex::new(ClientSizes::default()),
        progress: Condvar::new(),
        interrupted_ms: AtomicU32::new(0),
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
        {
            // Wait while a client that is there is far behind, as SSH would.
            let mut state = session.state();
            loop {
                let end = state.log.end();
                let held = state.clients.values().any(|client| client.holds_back(end));
                if !held || session.recently_interrupted() {
                    break;
                }
                state = session
                    .progress
                    .wait_timeout(state, Duration::from_millis(250))
                    .expect("session lock")
                    .0;
            }
        }
        match reader.read(&mut buffer) {
            Ok(0) => break,
            Ok(n) => {
                let mut state = session.state();
                let offset = state.log.end();
                if let Some((_, tracker)) = &mut state.integration {
                    tracker.observe(offset, &buffer[..n]);
                }
                state.log.push(&buffer[..n]);
                state.last_output = SystemTime::now();
                state
                    .clients
                    .retain(|_, client| (client.notify)(Wake::Output));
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
        // Attached clients still send what output they have not, then the exit.
        let mut state = session.state();
        state.exit_code = Some(code);
        for client in state.clients.values() {
            (client.notify)(Wake::Exited(code));
        }
        state.log.clone()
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

/// What the sender of a client attached over SSH acts on.
enum StreamEvent {
    Wake(Wake),
    /// A message to send as it is, such as an input acknowledgement.
    Control(ServerMessage),
    /// The client has the output before this offset.
    OutputAcked(u64),
    /// The client's input up to this offset was typed into the session just now.
    InputWritten(u64),
    /// The user pressed Ctrl-C (or the like).
    Interrupt,
}

/// The optional parts of the protocol a client asked for that this daemon agrees to.
fn agreed_features(request: &AttachRequest) -> Vec<String> {
    let supported = [
        feature::FLOW,
        feature::SKIP,
        feature::ECHO,
        feature::UDP,
        feature::INTEGRATION,
        feature::FOCUS,
        feature::INBOX,
    ];
    request
        .features
        .iter()
        .filter(|name| supported.contains(&name.as_str()))
        .filter(|name| name.as_str() != feature::UDP || udp_server::get().is_some())
        .cloned()
        .collect()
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
    if let Some(identity) = request.client.as_deref().cloned() {
        // Off the attach's path: the file is written to disk.
        let session_name = request.session.clone();
        thread::spawn(move || {
            if let Err(error) = crate::visitors::record(&identity, &session_name) {
                log(&format!("could not record the client: {error:#}"));
            }
        });
    }
    let mut features = agreed_features(&request);
    let has_flow = features.iter().any(|name| name == feature::FLOW);
    // Only a client that says which device it is can be sent files.
    let receiving_device = request
        .client
        .as_deref()
        .and_then(|identity| identity.device_id.clone())
        .filter(|device| crate::outbox::is_usable_device_id(device));
    if receiving_device.is_none() {
        features.retain(|name| name != feature::INBOX);
    }
    let receiving_device =
        receiving_device.filter(|_| features.iter().any(|name| name == feature::INBOX));
    let connection_id = daemon.next_connection_id.fetch_add(1, Ordering::SeqCst);
    let last_heard_ms = Arc::new(AtomicU32::new(datagram::now_ms()));
    let acked = Arc::new(AtomicU64::new(0));
    let (sender, receiver) = mpsc::channel::<StreamEvent>();

    let busy = session.is_busy();
    let wants_integration = features.iter().any(|name| name == feature::INTEGRATION);
    let (from, wanted, adopted) = {
        // Finding the start and subscribing under one lock, so no output falls in between.
        let mut state = session.state();
        // A Ferry attaching afresh to an integrated shell adopts it: it gets the integration's
        // messages, then the running command's output, or nothing earlier when none runs.
        // A shell still starting says who it is in the output, from its start.
        let adopted = match &state.integration {
            Some((id, tracker)) if wants_integration && request.resume_output_offset.is_none() => {
                let (replay, start) = match tracker.replay() {
                    Some(replay) => (replay, tracker.running_from().unwrap_or(state.log.end())),
                    None => (Vec::new(), 0),
                };
                Some((
                    IntegrationReplay {
                        session_id: *id,
                        replay: base64::engine::general_purpose::STANDARD.encode(replay),
                        running: tracker.running_from().is_some(),
                    },
                    start,
                ))
            }
            _ => None,
        };
        let wanted = match (&adopted, request.resume_output_offset) {
            (_, Some(offset)) => offset,
            (Some((_, start)), None) => *start,
            (None, None) => state.log.end().saturating_sub(request.history_bytes),
        };
        let (from, _) = state.log.read_range(wanted, 0);
        acked.store(from, Ordering::Relaxed);
        if request.resume_output_offset.is_none() {
            state.fresh_attach_offset = state.log.end();
        }
        let wake = sender.clone();
        state.clients.insert(
            connection_id,
            Subscriber {
                notify: Box::new(move |event| wake.send(StreamEvent::Wake(event)).is_ok()),
                last_heard_ms: Some(last_heard_ms.clone()),
                acked: has_flow.then(|| acked.clone()),
                receiver: receiving_device.clone(),
            },
        );
        if let Some(code) = state.exit_code {
            let _ = sender.send(StreamEvent::Wake(Wake::Exited(code)));
        }
        (from, wanted, adopted.map(|(replay, _)| replay))
    };
    let udp = if features.iter().any(|name| name == feature::UDP) {
        let offer = udp_server::get().and_then(|server| {
            server
                .open_channel(
                    session.clone(),
                    &request.client_id,
                    receiving_device.clone(),
                )
                .map_err(|error| log(&format!("could not open a UDP channel: {error:#}")))
                .ok()
        });
        if offer.is_none() {
            features.retain(|name| name != feature::UDP);
        }
        offer
    } else {
        None
    };
    let has = |name: &str| features.iter().any(|agreed| agreed == name);
    let options = StreamOptions {
        flow: has(feature::FLOW),
        skip: has(feature::SKIP),
        echo: has(feature::ECHO),
    };
    // Written before the writer thread starts, so that it comes before any output.
    let mut writer = writer;
    let attached = ServerMessage::Attached(Attached {
        created,
        output_offset: from,
        truncated: from > wanted,
        input_received: session.input_received(&request.client_id),
        shell: session.shell.clone(),
        busy,
        features,
        udp,
        integration: adopted,
    });
    if let Err(error) = write_frame(&mut writer, &attached.encode()) {
        session.unsubscribe(connection_id);
        return Err(error.into());
    }

    // The writer thread owns the socket's write half.
    let writer_thread = {
        let session = session.clone();
        let acked = acked.clone();
        thread::spawn(move || send_stream(&session, writer, &receiver, from, &acked, options))
    };

    // The most recently attached client decides the size (see [`ClientSizes`]). A full-screen
    // program in a session attached afresh is made to redraw by changing the size briefly.
    let is_fresh = request.resume_output_offset.is_none();
    if !created && is_fresh && busy && request.rows > 1 {
        session.terminal.resize(request.cols, request.rows - 1);
        thread::sleep(Duration::from_millis(30));
    }
    session.terminal.resize(request.cols, request.rows);
    session
        .sizes()
        .reported(&request.client_id, (request.cols, request.rows));

    let result = read_client_input(
        &session,
        &request.client_id,
        &sender,
        &last_heard_ms,
        &mut reader,
    );

    session.unsubscribe(connection_id);
    drop(sender);
    let _ = writer_thread.join();
    result
}

#[derive(Clone, Copy)]
struct StreamOptions {
    flow: bool,
    skip: bool,
    echo: bool,
}

/// Sends a client attached over SSH its messages and the session's output from `next` on,
/// until the connection or the session ends.
fn send_stream(
    session: &Session,
    mut writer: Stream,
    events: &Receiver<StreamEvent>,
    mut next: u64,
    shared_acked: &AtomicU64,
    options: StreamOptions,
) {
    let mut sender = StreamSender {
        next,
        acked: next,
        acks: VecDeque::new(),
        interrupted_at: None,
        echoes: VecDeque::new(),
        exited: None,
        alt_screen: AltScreenTracker::default(),
        options,
    };
    let result = (|| -> io::Result<()> {
        loop {
            sender.send_output(session, &mut writer)?;
            next = sender.next;
            if let Some(code) = sender.exited {
                if next >= session.state().log.end() {
                    write_frame(&mut writer, &ServerMessage::Exited { code }.encode())?;
                    return Ok(());
                }
            }
            let now = Instant::now();
            while let Some(&(due, input)) = sender.echoes.front() {
                if due > now {
                    break;
                }
                sender.echoes.pop_front();
                let output = session.state().log.end();
                write_frame(
                    &mut writer,
                    &ServerMessage::EchoAck { input, output }.encode(),
                )?;
            }
            let deadline = [
                sender.echoes.front().map(|(due, _)| *due),
                sender
                    .interrupted_at
                    .map(|at| at + skip::SKIP_WINDOW)
                    .filter(|end| *end > now),
            ]
            .into_iter()
            .flatten()
            .min();
            let event = match deadline {
                Some(deadline) => {
                    match events.recv_timeout(deadline.saturating_duration_since(now)) {
                        Ok(event) => event,
                        Err(RecvTimeoutError::Timeout) => continue,
                        Err(RecvTimeoutError::Disconnected) => return Ok(()),
                    }
                }
                None => match events.recv() {
                    Ok(event) => event,
                    Err(_) => return Ok(()),
                },
            };
            let mut pending = Some(event);
            while let Some(event) = pending.take().or_else(|| events.try_recv().ok()) {
                sender.handle(event, &mut writer)?;
            }
            if shared_acked.swap(sender.acked, Ordering::Relaxed) != sender.acked {
                session.note_progress();
            }
        }
    })();
    let _ = result;
    let _ = writer.shutdown(std::net::Shutdown::Both);
}

struct StreamSender {
    /// The offset of the next output byte to send.
    next: u64,
    /// The client has the output before this ([`StreamOptions::flow`]).
    acked: u64,
    /// Recent acknowledgements, for the delivery rate.
    acks: VecDeque<(Instant, u64)>,
    interrupted_at: Option<Instant>,
    /// Echo acknowledgements due: when, and for input up to where.
    echoes: VecDeque<(Instant, u64)>,
    exited: Option<i32>,
    alt_screen: AltScreenTracker,
    options: StreamOptions,
}

impl StreamSender {
    fn handle(&mut self, event: StreamEvent, writer: &mut Stream) -> io::Result<()> {
        match event {
            StreamEvent::Wake(Wake::Output) => {}
            StreamEvent::Wake(Wake::Exited(code)) => self.exited = Some(code),
            StreamEvent::Wake(Wake::Outbox) => {
                write_frame(writer, &ServerMessage::OutboxChanged.encode())?
            }
            StreamEvent::Control(message) => write_frame(writer, &message.encode())?,
            StreamEvent::OutputAcked(received) => {
                if received > self.acked {
                    self.acked = received;
                    let now = Instant::now();
                    self.acks.push_back((now, received));
                    while self
                        .acks
                        .front()
                        .is_some_and(|(at, _)| now.duration_since(*at) > Duration::from_secs(2))
                    {
                        self.acks.pop_front();
                    }
                }
            }
            StreamEvent::InputWritten(input) => {
                if self.options.echo {
                    self.echoes.push_back((Instant::now() + ECHO_DELAY, input));
                }
            }
            StreamEvent::Interrupt => {
                if self.options.skip {
                    self.interrupted_at = Some(Instant::now());
                }
            }
        }
        Ok(())
    }

    /// How much unacknowledged output may be on the way: what the link delivers in
    /// [`STREAM_WINDOW_TIME`], judged by the acknowledgements of the last two seconds.
    fn window(&self) -> u64 {
        if !self.options.flow {
            return u64::MAX;
        }
        let rate = match (self.acks.front(), self.acks.back()) {
            (Some((first_at, first)), Some((last_at, last))) if last_at > first_at => {
                (last - first) as f64 / last_at.duration_since(*first_at).as_secs_f64()
            }
            _ => 0.0,
        };
        // Room to grow: the window allows twice what was delivered.
        let window = 2.0 * rate * STREAM_WINDOW_TIME.as_secs_f64();
        (window as u64).max(MIN_STREAM_WINDOW)
    }

    fn is_skipping(&self) -> bool {
        self.interrupted_at
            .is_some_and(|at| at.elapsed() < skip::SKIP_WINDOW)
    }

    fn send_output(&mut self, session: &Session, writer: &mut Stream) -> io::Result<()> {
        loop {
            {
                let interrupted = self.is_skipping();
                if let Some(plan) = plan_skip(session, self.next, &self.alt_screen, interrupted) {
                    self.alt_screen.set_active(plan.alt_screen);
                    write_frame(
                        writer,
                        &ServerMessage::Skipped {
                            from: self.next,
                            to: plan.to,
                            data: plan.replacement,
                        }
                        .encode(),
                    )?;
                    self.next = plan.to;
                    if plan.alt_screen {
                        session.redraw();
                    }
                    continue;
                }
            }
            let limit = self.acked.saturating_add(self.window());
            let state = session.state();
            let end = state.log.end();
            if self.next >= end || self.next >= limit {
                return Ok(());
            }
            let max = (end.min(limit) - self.next).min(MAX_DATA_CHUNK as u64) as usize;
            let (from, data) = state.log.read_range(self.next, max);
            drop(state);
            if data.is_empty() {
                return Ok(());
            }
            self.alt_screen.observe(&data);
            self.next = from + data.len() as u64;
            write_frame(
                writer,
                &ServerMessage::Output { offset: from, data }.encode(),
            )?;
        }
    }
}

/// A skip from `next` to the latest output: when the client is far behind and pressed
/// Ctrl-C (`interrupted`), or when the log no longer has the output from `next`.
pub(crate) fn plan_skip(
    session: &Session,
    next: u64,
    alt_screen: &AltScreenTracker,
    interrupted: bool,
) -> Option<skip::Plan> {
    let state = session.state();
    let start = state.log.start();
    if next < start {
        let (_, data) = state.log.read_from(start);
        return Some(skip::plan_after_eviction(
            state.log.evicted(),
            next,
            start,
            &data,
        ));
    }
    if !interrupted || state.log.end().saturating_sub(next) <= skip::SKIP_THRESHOLD {
        return None;
    }
    let (from, data) = state.log.read_from(next);
    drop(state);
    skip::plan(&data, from, alt_screen.is_active())
}

fn read_client_input(
    session: &Session,
    client_id: &str,
    sender: &Sender<StreamEvent>,
    last_heard_ms: &AtomicU32,
    reader: &mut Stream,
) -> Result<()> {
    loop {
        let message = match ClientMessage::read_from(reader) {
            Ok(message) => message,
            Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        last_heard_ms.store(datagram::now_ms(), Ordering::Relaxed);
        match message {
            ClientMessage::Input { offset, data } => {
                let (received, fresh) = session.write_input(client_id, offset, &data)?;
                if !fresh.is_empty() {
                    let _ = sender.send(StreamEvent::InputWritten(received));
                    if skip::is_interrupt(fresh) {
                        let _ = sender.send(StreamEvent::Interrupt);
                    }
                }
                let _ = sender.send(StreamEvent::Control(ServerMessage::InputAck { received }));
            }
            ClientMessage::Resize { cols, rows } => session.resize(client_id, cols, rows),
            ClientMessage::Ping => {
                let _ = sender.send(StreamEvent::Control(ServerMessage::Pong));
            }
            ClientMessage::OutputAck { received } => {
                let _ = sender.send(StreamEvent::OutputAcked(received));
            }
            ClientMessage::Hello(_) => anyhow::bail!("unexpected second hello"),
        }
    }
}

#[cfg(test)]
#[path = "daemon_tests.rs"]
mod tests;
