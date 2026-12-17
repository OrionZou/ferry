//! Attaching the local terminal to a remote session, and keeping it attached across network
//! interruptions.
//!
//! The client reaches the session over SSH first. When the daemon offers a UDP channel (see
//! [`crate::udp_client`]), the client moves there once the daemon answers on it and closes the
//! SSH connection; from then on, losing the network, changing networks or sleeping does not
//! end anything, and the session shows again as soon as packets get through. Without UDP (a
//! firewall, an older daemon, `--no-udp`), the client stays on SSH and connects again when
//! the connection is lost, as before. Over UDP gone quiet for long, it tries SSH as well.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, BufRead as _, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::sync::Arc;
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};
use base64::Engine as _;

use crate::datagram::{ChannelKey, EchoAck, Segment, ServerPacket};
use crate::predict::Predictor;
use crate::protocol::{
    feature, write_frame, AttachRequest, ClientMessage, Hello, Request, ServerMessage, UdpOffer,
    PROTOCOL_VERSION,
};
use crate::remote::{self, CommandShell, RemoteInfo, SshTarget};
use crate::terminal::{text, AltScreenTracker, LinkState, WholeChars};
use crate::udp_client::{ClientState, LinkEvent, Received, UdpLink};
use crate::{clipboard, local};

/// How often the client checks that the connection still works.
const PING_INTERVAL: Duration = Duration::from_secs(3);
/// Without any message from the remote host for this long, the connection counts as lost.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// How long to wait before saying that the connection is being restored.
const NOTICE_DELAY: Duration = Duration::from_millis(1500);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(10);

/// After attaching or a change of the terminal's size, output is held back (see
/// [`OutputHold`]) until it pauses this long, or for this long at most.
const HOLD_QUIET: Duration = Duration::from_millis(400);
const HOLD_MAX: Duration = Duration::from_secs(3);

/// A UDP channel the daemon has not answered on in this long is given up for this
/// connection: UDP does not get through.
const UDP_SETUP_LIMIT: Duration = Duration::from_secs(5);

/// Over UDP silent this long, the client connects over SSH as well, in case UDP stopped
/// getting through; again after twice as long each time, up to a limit. (A daemon that
/// restarted says so at once; see `Received::UnknownChannel`.)
const SSH_FALLBACK_AFTER: Duration = Duration::from_secs(15);
const MAX_SSH_FALLBACK_DELAY: Duration = Duration::from_secs(120);

/// After a failed fetch of the files the host holds for this device, it is tried again after
/// this long, doubling up to the most.
const INBOX_RETRY_FIRST: Duration = Duration::from_secs(30);
const INBOX_RETRY_MAX: Duration = Duration::from_secs(300);

/// The first connection: how many times it is tried when it fails before reaching the host
/// (each attempt with a short timeout, see `local::SshTransport`). On a lossy network a TCP
/// handshake can take many seconds, for the lost SYNs are sent again after ever longer waits;
/// a new connection starts over with a short wait, so trying again soon gets through sooner
/// than waiting longer.
const FIRST_CONNECT_ATTEMPTS: u32 = 6;

/// What ssh says when trying again cannot help.
pub(crate) const PERMANENT_SSH_ERRORS: &[&str] = &[
    "Permission denied",
    "Host key verification failed",
    "REMOTE HOST IDENTIFICATION HAS CHANGED",
    "Could not resolve hostname",
    "Connection refused",
    "Too many authentication failures",
];

/// How often a client with flow control acknowledges output over SSH.
const OUTPUT_ACK_INTERVAL: Duration = Duration::from_millis(50);
const OUTPUT_ACK_BYTES: u64 = 16 << 10;

/// Ctrl-^, which starts an escape: `.` then detaches, a second Ctrl-^ sends one.
const ESCAPE: u8 = 0x1e;

/// What `ferry-remote DESTINATION SESSION` attaches with (see [`attach`]).
pub struct AttachOptions {
    pub target: SshTarget,
    pub session: String,
    /// How many bytes of earlier output to show when attaching to an existing session.
    pub history_bytes: u64,
    /// Where a newly started session's shell starts.
    pub cwd: Option<String>,
    /// A command that a newly started session's shell runs first, as if typed.
    pub start_command: Option<String>,
    /// The host name `ssh` connects to, for reaching the daemon over UDP.
    pub hostname: Option<String>,
    /// Whether to move to UDP when the daemon offers it.
    pub udp: bool,
}

/// Runs a command on the remote host with its input and output as byte streams: `ssh` for
/// the command line, an SSH library in an app.
pub trait Transport: Send + Sync {
    /// Starts `command` on the host. `batch` means nobody is there to answer questions (such
    /// as a password prompt) while reconnecting.
    fn open(&self, command: &str, stage: Stage, batch: bool) -> Result<RemoteProcess>;

    /// When the first connection's check did not start the proxy: finds a compatible worker
    /// on the host (installing one if this transport can), given what the check printed if
    /// it ran under a POSIX shell. Returns the host's details and the worker's path.
    fn prepare_worker(&self, checked: Option<RemoteInfo>) -> Result<(RemoteInfo, String)>;

    /// Addresses the host may be reached at over UDP, besides the one its SSH server reported.
    fn host_addresses(&self) -> Vec<IpAddr> {
        Vec::new()
    }

    /// Mirrors the folder `local` to the host by running `command` there (see
    /// [`crate::clipboard`]).
    fn sync_clipboard(&self, command: &str, local: &Path) -> Result<()> {
        let _ = (command, local);
        bail!("this client cannot copy files to the host")
    }

    /// Fetches the files waiting on the host for `device` into the folder `inbox` by running
    /// `command` there (see [`crate::inbox`]); returns how many it saved.
    fn fetch_outbox(&self, command: &str, inbox: &Path, device: &str) -> Result<usize> {
        let _ = (command, inbox, device);
        bail!("this client cannot receive files from the host")
    }

    /// UDP got through to the host.
    fn note_udp_working(&self) {}

    /// UDP does not get through to the host. Returns a command that would let it through
    /// the host's firewall, to mention to the user.
    fn note_udp_blocked(&self) -> Option<String> {
        None
    }
}

/// A command running on the remote host (see [`Transport::open`]).
pub struct RemoteProcess {
    pub stdin: Box<dyn Write + Send>,
    pub stdout: Box<dyn Read + Send>,
    /// What the transport itself says, such as ssh's errors; for the first connection,
    /// lines saying that trying again cannot help are recognized (see
    /// [`PERMANENT_SSH_ERRORS`]).
    pub stderr: Option<Box<dyn Read + Send>>,
    pub handle: Box<dyn ProcessHandle>,
}

pub trait ProcessHandle: Send {
    /// Waits for the command to end; its exit code, when it has one. A transport that could
    /// not reach the host says 255, as ssh does.
    fn wait(&mut self) -> Option<i32>;
    fn kill(&mut self);
}

/// Where the session is shown: the local terminal for the command line, a terminal view in
/// an app. The session's output goes to a writer of its own (see [`Session::new`]).
pub trait Frontend: Send {
    /// The terminal's size in columns and rows.
    fn size(&self) -> (u16, u16);
    /// Whether the size changed since the last call.
    fn take_window_change(&self) -> bool;
    fn report_link_state(&mut self, state: LinkState, session: &str);
    /// Shows a status line.
    fn notice(&mut self, message: &str);
    /// The frontend shows the link state itself (see [`crate::terminal::report_link_state`]),
    /// so losing and regaining the connection is not written into the output.
    fn shows_link_state(&self) -> bool;
    /// The frontend is Ferry, which adopts a session's integrated shell (see
    /// [`crate::integration`]). Others get the output without the integration's messages.
    fn adopts_integration(&self) -> bool;
}

/// What a [`Session`] attaches to and how.
pub struct SessionOptions {
    pub session: String,
    /// How many bytes of earlier output to show when attaching to an existing session.
    pub history_bytes: u64,
    /// Where a newly started session's shell starts.
    pub cwd: Option<String>,
    /// A command that a newly started session's shell runs first, as if typed.
    pub start_command: Option<String>,
    /// Whether to move to UDP when the daemon offers it.
    pub udp: bool,
    /// The local clipboard folder to mirror to the host (see [`crate::clipboard`]).
    pub clipboard_dir: Option<PathBuf>,
    /// The local inbox folder to save files sent from the host into (see [`crate::inbox`]).
    pub inbox_dir: Option<PathBuf>,
    /// Ctrl-^ starts an escape in the input: `.` then detaches.
    pub escape_key: bool,
    /// Environment for a newly started session, such as `TERM` and `LANG`.
    pub env: Vec<(String, String)>,
}

/// How a session ended for this client.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// The session's shell exited with this code.
    Exited(i32),
    /// The user detached; the session keeps running.
    Detached,
}

/// Tells a running [`Session`] what the user does. Cloneable, and usable from any thread.
#[derive(Clone)]
pub struct SessionControl {
    events: Sender<Event>,
}

impl SessionControl {
    /// Typed input (or pasted text) for the session. Returns false once the session is over.
    pub fn input(&self, bytes: Vec<u8>) -> bool {
        self.events.send(Event::Input(bytes)).is_ok()
    }

    /// The user turned to this client: the session takes its size.
    pub fn focus(&self) -> bool {
        self.events.send(Event::Focus).is_ok()
    }

    /// Leaves the session running and ends [`Session::run`].
    pub fn detach(&self) -> bool {
        self.events.send(Event::Detach).is_ok()
    }

    /// The input ended, as stdin does: nothing changes.
    pub fn input_closed(&self) -> bool {
        self.events.send(Event::InputClosed).is_ok()
    }
}

enum Event {
    Input(Vec<u8>),
    InputClosed,
    Focus,
    Detach,
    Server(u64, ServerMessage),
    /// The first connection's check found the worker and started its proxy; what it printed.
    Bootstrapped(u64, String),
    /// The first connection's check ended without starting the proxy; what it printed.
    BootstrapEnded(u64, String),
    Lost(u64),
    Link(LinkEvent),
    /// A mirroring of the clipboard folder to the host finished.
    ClipboardSynced(std::result::Result<(), String>),
    /// A fetch of the files waiting on the host finished: how many were saved.
    OutboxFetched(std::result::Result<usize, String>),
}

/// The state of fetching the files the host's outbox holds for this device (see
/// [`crate::inbox`]).
struct InboxFetch {
    /// Where to save them, and the device they are for; without both nothing is fetched.
    target: Option<(PathBuf, String)>,
    running: bool,
    /// Fetch again once the current fetch is done.
    again: bool,
    /// After a failed fetch: when to try again, and how long to wait after the next failure.
    retry_at: Option<Instant>,
    retry_delay: Duration,
    /// The highest outbox count seen on the UDP channel (see `ServerPacket::outbox`).
    udp_count: u64,
}

/// The state of mirroring the clipboard folder to the host.
#[derive(Default)]
struct ClipboardMirror {
    /// The folder on this computer, from Ferry; without it there is nothing to mirror.
    local_dir: Option<std::path::PathBuf>,
    running: bool,
    /// Mirror again once the current mirroring is done.
    again: bool,
    /// Files to type the paths of once mirrored, one list per paste.
    pastes: Vec<Vec<String>>,
}

struct Connection {
    generation: u64,
    handle: Box<dyn ProcessHandle>,
    writer: Box<dyn Write + Send>,
    attached: bool,
    opened: Instant,
    /// The optional parts of the protocol agreed on for this connection.
    features: Vec<String>,
    /// Passes on ssh's errors for the first connection, and tells whether one of them says
    /// that trying again cannot help.
    stderr: Option<thread::JoinHandle<bool>>,
}

impl Connection {
    fn send(&mut self, message: &ClientMessage) -> bool {
        write_frame(&mut self.writer, &message.encode()).is_ok()
    }

    fn has(&self, name: &str) -> bool {
        self.features.iter().any(|agreed| agreed == name)
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        self.handle.kill();
        self.handle.wait();
    }
}

struct Client {
    options: SessionOptions,
    transport: Arc<dyn Transport>,
    frontend: Box<dyn Frontend>,
    /// The frontend shows the link state itself (see [`Frontend::shows_link_state`]).
    shows_link_state: bool,
    /// The frontend adopts integrated shells (see [`Frontend::adopts_integration`]).
    adopts_integration: bool,
    /// The remote command that runs the worker's proxy, once known.
    proxy_command: Option<String>,
    remote_info: Option<RemoteInfo>,
    /// The worker's path on the host, for commands besides the proxy.
    worker_path: Option<String>,
    /// Mirroring the clipboard folder to the host (see [`crate::clipboard`]).
    clipboard: ClipboardMirror,
    /// Fetching files sent from the host (see [`crate::inbox`]).
    inbox: InboxFetch,
    /// In a terminal other than Ferry, takes out the messages of a shell started with Ferry's
    /// integration (see [`crate::integration`]).
    integration_stripper: Option<crate::integration::Stripper>,
    client_id: String,
    events: Sender<Event>,
    connection: Option<Connection>,
    next_generation: u64,
    link: Option<UdpLink>,
    /// UDP did not get through on this connection; stay on SSH until the next one.
    udp_failed: bool,
    /// UDP got through at some point while attached.
    udp_worked: bool,
    /// The user was told that UDP does not get through.
    udp_blocked_noted: bool,
    /// How long to wait before the next SSH attempt while UDP is silent.
    ssh_fallback_delay: Duration,
    /// The offset of the next output byte expected; `None` until first attached.
    next_output: Option<u64>,
    /// The output acknowledged over SSH so far, and when.
    output_acked: u64,
    output_acked_at: Instant,
    /// Input typed so far, counted in bytes.
    input_total: u64,
    /// Input the session has not confirmed yet, starting at `input_total - unacked.len()`.
    unacked: VecDeque<u8>,
    escape_pending: bool,
    last_heard: Instant,
    last_ping: Instant,
    disconnected_since: Option<Instant>,
    reconnect_at: Instant,
    reconnect_delay: Duration,
    notice_shown: bool,
    /// The link state last reported to the terminal.
    reported_link: Option<LinkState>,
    alt_screen: AltScreenTracker,
    /// The session ended with this code after this much output, which has not all arrived.
    pending_exit: Option<(i32, u64)>,
    /// The latest echo acknowledgement (see [`EchoAck`]).
    echo: EchoAck,
    /// Output skipped lately, shown in one notice once skipping stops.
    skipped: Option<(u64, Instant)>,
    /// Predicted echoes of what the user types.
    predictor: Predictor,
    /// The round trip over SSH, from pings, and when the last ping went.
    ssh_rtt_ms: Option<f64>,
    ping_sent: Option<Instant>,
    /// The optional parts of the protocol agreed on when last attached.
    features: Vec<String>,
    /// How many times the user turned to this client (see [`feature::FOCUS`]).
    focus_count: u32,
    /// Output held back after attaching or a size change.
    hold: OutputHold,
    /// The terminal, written to in whole characters so that what the client writes between
    /// pieces of output is not taken for the rest of one (see [`WholeChars`]).
    stdout: WholeChars<Box<dyn Write + Send>>,
}

/// After attaching or a change of the terminal's size, a program in the session may draw
/// itself again from the start: Claude Code, for one, prints its whole conversation again when
/// the width changes. Written as it arrived, that would scroll the terminal through all of it,
/// for as long as it takes to come over the network. Held back until it pauses (or for
/// [`HOLD_MAX`] at most) and then written at once, it shows the end straight away.
#[derive(Default)]
pub(crate) struct OutputHold {
    /// While holding: until when at most, and when output last arrived.
    window: Option<(Instant, Instant)>,
    held: Vec<u8>,
}

impl OutputHold {
    /// Starts holding output back from `now`.
    pub(crate) fn start(&mut self, now: Instant) {
        self.window = Some((now + HOLD_MAX, now));
    }

    pub(crate) fn is_holding(&self) -> bool {
        self.window.is_some()
    }

    /// How many bytes are held back.
    pub(crate) fn held_len(&self) -> u64 {
        self.held.len() as u64
    }

    pub(crate) fn push(&mut self, data: &[u8], now: Instant) {
        if let Some((_, last)) = &mut self.window {
            *last = now;
        }
        self.held.extend_from_slice(data);
    }

    /// When the held output is to be written.
    pub(crate) fn deadline(&self) -> Option<Instant> {
        self.window
            .map(|(until, last)| until.min(last + HOLD_QUIET))
    }

    /// Stops holding and returns what was held.
    pub(crate) fn release(&mut self) -> Vec<u8> {
        self.window = None;
        std::mem::take(&mut self.held)
    }
}

/// Attaches the local terminal to the session and returns the exit code to end with.
pub fn attach(options: AttachOptions) -> Result<i32> {
    crate::trace::init_from_env();
    let transport = Arc::new(local::SshTransport::new(
        options.target.clone(),
        options.udp.then(|| options.hostname.clone()).flatten(),
    ));
    if options.udp {
        crate::firewall::offer_to_open(&options.target);
    }
    let session_name = options.session.clone();
    let mut session = Session::new(
        SessionOptions {
            session: options.session,
            history_bytes: options.history_bytes,
            cwd: options.cwd,
            start_command: options.start_command,
            udp: options.udp,
            clipboard_dir: std::env::var_os(clipboard::DIR_ENV)
                .filter(|dir| !dir.is_empty())
                .map(PathBuf::from),
            inbox_dir: crate::inbox::local_dir(),
            escape_key: true,
            env: local::locale_env(),
        },
        transport,
        Box::new(local::TerminalFrontend::new()),
        Box::new(crate::terminal::Output::stdout()?),
    );
    // The first connection may ask for a password, so the terminal is still in normal mode.
    session.connect()?;

    let raw_mode = crate::terminal::RawMode::enter()?;
    crate::terminal::watch_window_changes();
    local::spawn_stdin_reader(session.control());
    let outcome = session.run();
    drop(raw_mode);
    match outcome? {
        Outcome::Exited(code) => Ok(code),
        Outcome::Detached => {
            eprintln!(
                "[ferry-remote] {}",
                text(
                    &format!("Detached. Session \"{session_name}\" keeps running."),
                    &format!("已断开，会话“{session_name}”仍在运行。"),
                )
            );
            Ok(0)
        }
    }
}

/// A session attached to, kept attached across network interruptions, shown in a
/// [`Frontend`].
pub struct Session {
    client: Client,
    receiver: Receiver<Event>,
}

impl Session {
    pub fn new(
        options: SessionOptions,
        transport: Arc<dyn Transport>,
        frontend: Box<dyn Frontend>,
        output: Box<dyn Write + Send>,
    ) -> Self {
        let (events, receiver) = mpsc::channel();
        let shows_link_state = frontend.shows_link_state();
        let adopts_integration = frontend.adopts_integration();
        let (cols, rows) = frontend.size();
        let inbox_target = options.inbox_dir.clone().zip(
            crate::identity::client_identity()
                .device_id
                .filter(|device| crate::outbox::is_usable_device_id(device)),
        );
        let client = Client {
            clipboard: ClipboardMirror {
                local_dir: options.clipboard_dir.clone(),
                ..ClipboardMirror::default()
            },
            inbox: InboxFetch {
                target: inbox_target,
                running: false,
                again: false,
                retry_at: None,
                retry_delay: INBOX_RETRY_FIRST,
                udp_count: 0,
            },
            options,
            transport,
            frontend,
            shows_link_state,
            adopts_integration,
            proxy_command: None,
            remote_info: None,
            worker_path: None,
            integration_stripper: (!adopts_integration).then(crate::integration::Stripper::default),
            client_id: random_id(),
            events,
            connection: None,
            next_generation: 1,
            link: None,
            udp_failed: false,
            udp_worked: false,
            udp_blocked_noted: false,
            ssh_fallback_delay: SSH_FALLBACK_AFTER,
            next_output: None,
            output_acked: 0,
            output_acked_at: Instant::now(),
            input_total: 0,
            unacked: VecDeque::new(),
            escape_pending: false,
            hold: OutputHold::default(),
            last_heard: Instant::now(),
            last_ping: Instant::now(),
            disconnected_since: None,
            reconnect_at: Instant::now(),
            reconnect_delay: Duration::from_millis(500),
            notice_shown: false,
            reported_link: None,
            alt_screen: AltScreenTracker::default(),
            pending_exit: None,
            echo: EchoAck::default(),
            skipped: None,
            predictor: Predictor::new(cols, rows),
            ssh_rtt_ms: None,
            ping_sent: None,
            features: Vec::new(),
            focus_count: 0,
            stdout: WholeChars::new(output),
        };
        Self { client, receiver }
    }

    pub fn control(&self) -> SessionControl {
        SessionControl {
            events: self.client.events.clone(),
        }
    }

    /// Connects and attaches, creating the session if needed. Input sent meanwhile goes to
    /// the session once attached.
    pub fn connect(&mut self) -> Result<()> {
        let client = &mut self.client;
        client.open_first_connection()?;
        client.wait_for_first_attach(&self.receiver)?;
        // The host gets the clipboard folder once attached (a newly pasted file waits for it).
        if client.clipboard.local_dir.is_some() {
            client.sync_clipboard();
        }
        Ok(())
    }

    /// Shows the session until it ends or the user detaches, reconnecting as needed.
    pub fn run(mut self) -> Result<Outcome> {
        let outcome = self.client.run(&self.receiver);
        let session = self.client.options.session.clone();
        self.client
            .frontend
            .report_link_state(LinkState::Off, &session);
        outcome
    }

    /// What the host's check found, once connected.
    pub fn remote_info(&self) -> Option<&RemoteInfo> {
        self.client.remote_info.as_ref()
    }
}

fn random_id() -> String {
    let mut bytes = [0u8; 8];
    if crate::datagram::random_bytes(&mut bytes).is_err() {
        let _ = File::open("/dev/urandom").and_then(|mut file| file.read_exact(&mut bytes));
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// What the first connection is running.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Stage {
    /// The check that becomes the proxy when it finds this version of the worker.
    Bootstrap,
    Proxy,
}

impl Client {
    /// Starts the first connection: one SSH connection that checks the host and, when this
    /// version of the worker is there, attaches right away.
    fn open_first_connection(&mut self) -> Result<()> {
        self.spawn_ssh(&remote::bootstrap_command(), false, Stage::Bootstrap)
    }

    /// Checks the host the slow way (which also finds Windows hosts), installs or updates
    /// the worker when needed, and connects to its proxy.
    fn connect_after_check(&mut self, checked: Option<RemoteInfo>) -> Result<()> {
        let (info, worker) = self.transport.prepare_worker(checked)?;
        self.proxy_command = Some(info.worker_command(&worker, &["proxy"]));
        self.worker_path = Some(worker);
        self.remote_info = Some(info);
        self.open_connection(false)
    }

    /// Starts `ssh` to the remote proxy and sends the attach request.
    fn open_connection(&mut self, batch: bool) -> Result<()> {
        let command = self
            .proxy_command
            .clone()
            .context("the worker's location is not known")?;
        self.spawn_ssh(&command, batch, Stage::Proxy)
    }

    fn spawn_ssh(&mut self, command: &str, batch: bool, stage: Stage) -> Result<()> {
        let generation = self.next_generation;
        self.next_generation += 1;
        let RemoteProcess {
            stdin: writer,
            stdout,
            stderr,
            handle,
        } = self.transport.open(command, stage, batch)?;
        let stderr = stderr.map(|stderr| {
            thread::spawn(move || {
                let mut stderr = BufReader::new(stderr);
                let mut line = Vec::new();
                let mut permanent = false;
                // The bootstrap is a POSIX shell command; on Windows, cmd.exe says it has no
                // `sh` (in two lines, in the system's language), and the client then goes the
                // Windows way. That is not for the terminal.
                let mut skip_lines = 0;
                while matches!(stderr.read_until(b'\n', &mut line), Ok(n) if n > 0) {
                    let text = String::from_utf8_lossy(&line);
                    permanent |= PERMANENT_SSH_ERRORS
                        .iter()
                        .any(|error| text.contains(error));
                    if stage == Stage::Bootstrap && line.starts_with(b"'sh' ") {
                        skip_lines = 2;
                    }
                    if skip_lines > 0 {
                        skip_lines -= 1;
                    } else {
                        let mut out = io::stderr();
                        let _ = out.write_all(&line);
                        let _ = out.flush();
                    }
                    line.clear();
                }
                permanent
            })
        });
        let events = self.events.clone();
        thread::spawn(move || {
            let mut stdout = BufReader::new(stdout);
            if stage == Stage::Bootstrap {
                let mut printed = String::new();
                loop {
                    let mut line = Vec::new();
                    match stdout.read_until(b'\n', &mut line) {
                        Ok(0) | Err(_) => {
                            crate::trace!("C bootstrap ended");
                            let _ = events.send(Event::BootstrapEnded(generation, printed));
                            let _ = events.send(Event::Lost(generation));
                            return;
                        }
                        Ok(_) => {
                            let line = String::from_utf8_lossy(&line);
                            crate::trace!("C bootstrap: {}", line.trim_end());
                            if line.trim() == remote::PROXY_MARKER {
                                let _ = events.send(Event::Bootstrapped(generation, printed));
                                break;
                            }
                            printed.push_str(&line);
                        }
                    }
                }
            }
            loop {
                match ServerMessage::read_from(&mut stdout) {
                    Ok(message) => {
                        if events.send(Event::Server(generation, message)).is_err() {
                            return;
                        }
                    }
                    Err(error) => {
                        crate::trace!("C ssh #{generation} lost: {error}");
                        let _ = events.send(Event::Lost(generation));
                        return;
                    }
                }
            }
        });

        let mut connection = Connection {
            generation,
            handle,
            writer,
            attached: false,
            opened: Instant::now(),
            features: Vec::new(),
            stderr,
        };
        // Sent at once even to the check: it reaches the proxy once that has started.
        let (cols, rows) = self.frontend.size();
        let mut features = vec![
            feature::FLOW.to_owned(),
            feature::SKIP.to_owned(),
            feature::ECHO.to_owned(),
            feature::FOCUS.to_owned(),
        ];
        if self.options.udp {
            features.push(feature::UDP.to_owned());
        }
        if self.adopts_integration {
            features.push(feature::INTEGRATION.to_owned());
        }
        if self.inbox.target.is_some() {
            features.push(feature::INBOX.to_owned());
        }
        let hello = ClientMessage::Hello(Hello {
            version: PROTOCOL_VERSION,
            request: Request::Attach(AttachRequest {
                session: self.options.session.clone(),
                client_id: self.client_id.clone(),
                cols,
                rows,
                resume_output_offset: self.next_output,
                history_bytes: self.options.history_bytes,
                cwd: self.options.cwd.clone(),
                env: self.options.env.clone(),
                features,
                client: Some(Box::new(crate::identity::client_identity())),
            }),
        });
        connection.send(&hello);
        crate::trace!("C ssh #{generation} started, hello sent");
        self.connection = Some(connection);
        Ok(())
    }

    fn wait_for_first_attach(&mut self, receiver: &Receiver<Event>) -> Result<()> {
        let cannot_connect = || {
            anyhow::anyhow!(
                "{}",
                text(
                    "Could not connect to the remote host.",
                    "无法连接到远程主机。"
                )
            )
        };
        let mut bootstrap_output = None;
        let mut attempts = 1;
        loop {
            match receiver.recv()? {
                Event::Server(_, ServerMessage::Error(message)) => bail!("{message}"),
                Event::Server(generation, message @ ServerMessage::Attached(_)) => {
                    if self.is_current(generation) {
                        self.handle_server_message(message)?;
                        return Ok(());
                    }
                }
                Event::Server(..) => {}
                Event::Bootstrapped(generation, printed) => {
                    if self.is_current(generation) {
                        if let Some((info, worker)) = remote::parse_bootstrap(&printed) {
                            self.proxy_command = Some(remote::worker_command(
                                CommandShell::Posix,
                                &worker,
                                &["proxy"],
                            ));
                            self.worker_path = Some(worker);
                            self.remote_info = Some(info);
                        }
                    }
                }
                Event::BootstrapEnded(generation, printed) => {
                    if self.is_current(generation) {
                        bootstrap_output = Some(printed);
                    }
                }
                Event::Lost(generation) => {
                    if !self.is_current(generation) {
                        continue;
                    }
                    let Some(printed) = bootstrap_output.take() else {
                        return Err(cannot_connect());
                    };
                    // The check ran but did not start the proxy: the worker is missing or of
                    // another version, or the host is not a POSIX one.
                    let (exit_code, permanent) = match self.connection.take() {
                        Some(mut connection) => (
                            connection.handle.wait(),
                            connection
                                .stderr
                                .take()
                                .is_some_and(|stderr| stderr.join().unwrap_or(false)),
                        ),
                        None => (None, true),
                    };
                    if exit_code == Some(255) && printed.trim().is_empty() {
                        // ssh did not get to run the check. Unless it said why that will not
                        // change, the network lost too much: it may well get through now.
                        if !permanent && attempts < FIRST_CONNECT_ATTEMPTS {
                            attempts += 1;
                            crate::trace!("C first connection failed, attempt {attempts}");
                            eprintln!(
                                "{}",
                                text(
                                    "ferry-remote: could not reach the host, trying again…",
                                    "ferry-remote：未能连上远程主机，正在重试……"
                                )
                            );
                            self.open_first_connection()?;
                            continue;
                        }
                        return Err(cannot_connect());
                    }
                    let checked = remote::parse_probe(&printed);
                    self.connect_after_check(checked)?;
                }
                // Input waits in `unacked` until attached, and focus is implied by attaching.
                Event::Input(bytes) => {
                    if self.handle_input(&bytes) {
                        bail!("detached");
                    }
                }
                Event::Detach => bail!("detached"),
                Event::InputClosed
                | Event::Focus
                | Event::Link(_)
                | Event::ClipboardSynced(_)
                | Event::OutboxFetched(_) => {}
            }
        }
    }

    fn run(&mut self, receiver: &Receiver<Event>) -> Result<Outcome> {
        loop {
            let now = Instant::now();
            let mut deadline = now + Duration::from_millis(100);
            if let Some(link) = &self.link {
                deadline = deadline.min(link.next_deadline(now));
            }
            if let Some(release_at) = self.hold.deadline() {
                deadline = deadline.min(release_at);
            }
            let event = match receiver.recv_timeout(deadline.saturating_duration_since(now)) {
                Ok(event) => Some(event),
                Err(RecvTimeoutError::Timeout) => None,
                Err(RecvTimeoutError::Disconnected) => bail!("event channel closed"),
            };
            let mut pending = event;
            while let Some(event) = pending.take().or_else(|| receiver.try_recv().ok()) {
                if let Some(outcome) = self.handle_event(event)? {
                    let _ = self.release_held_output();
                    if let Some(link) = &mut self.link {
                        link.close();
                    }
                    return Ok(outcome);
                }
            }
            if let Some(outcome) = self.finished_exit() {
                let _ = self.release_held_output();
                if let Some(link) = &mut self.link {
                    link.close();
                }
                return Ok(outcome);
            }
            self.tick();
        }
    }

    fn handle_event(&mut self, event: Event) -> Result<Option<Outcome>> {
        match event {
            Event::Input(bytes) => {
                if self.handle_input(&bytes) {
                    return Ok(Some(Outcome::Detached));
                }
            }
            Event::Detach => return Ok(Some(Outcome::Detached)),
            Event::Focus => self.focused(),
            Event::InputClosed | Event::Bootstrapped(..) | Event::BootstrapEnded(..) => {}
            Event::Server(generation, message) => {
                if !self.is_current(generation) {
                    return Ok(None);
                }
                // Refused while attaching again, as when the session has ended.
                if let ServerMessage::Error(message) = &message {
                    if !self.is_attached() {
                        bail!("{message}");
                    }
                }
                self.last_heard = Instant::now();
                // A connection that went silent answered again.
                if self.is_attached() && self.disconnected_since.take().is_some() {
                    self.reconnected_notice();
                }
                if let ServerMessage::Exited { code } = message {
                    return Ok(Some(Outcome::Exited(code)));
                }
                self.handle_server_message(message)?;
            }
            Event::Lost(generation) => {
                if self.is_current(generation) {
                    self.connection_lost();
                }
            }
            Event::Link(LinkEvent::Datagram {
                generation: _,
                from,
                bytes,
            }) => self.handle_datagram(from, &bytes)?,
            Event::ClipboardSynced(result) => self.clipboard_synced(result),
            Event::OutboxFetched(result) => self.outbox_fetched(result),
        }
        Ok(None)
    }

    fn is_current(&self, generation: u64) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.generation == generation)
    }

    fn is_attached(&self) -> bool {
        self.connection
            .as_ref()
            .is_some_and(|connection| connection.attached)
    }

    fn udp_established(&self) -> bool {
        self.link.as_ref().is_some_and(UdpLink::is_established)
    }

    /// The user turned to this client: the session takes its size, even an unchanged one.
    fn focused(&mut self) {
        self.focus_count = self.focus_count.wrapping_add(1).max(1);
        // Over SSH a size report does it, whatever the daemon's version.
        self.send_size(false);
        self.poll_link();
    }

    /// Handles typed bytes. Returns whether the user asked to detach.
    fn handle_input(&mut self, bytes: &[u8]) -> bool {
        // Ferry's requests come in the input too; they are not for the session.
        let (requests, bytes) = clipboard::take_requests(bytes);
        for request in requests {
            match request {
                clipboard::Request::Sync => self.sync_clipboard(),
                clipboard::Request::Paste(names) => {
                    if !names.is_empty() {
                        self.clipboard.pastes.push(names);
                        self.sync_clipboard();
                    }
                }
            }
        }
        let mut input = Vec::with_capacity(bytes.len());
        for &byte in &bytes {
            if !self.options.escape_key {
                input.push(byte);
            } else if self.escape_pending {
                self.escape_pending = false;
                match byte {
                    b'.' => return true,
                    ESCAPE => input.push(ESCAPE),
                    other => input.extend([ESCAPE, other]),
                }
            } else if byte == ESCAPE {
                self.escape_pending = true;
            } else {
                input.push(byte);
            }
        }
        if input.is_empty() {
            return false;
        }
        self.send_input(input, true);
        false
    }

    /// Sends input to the session, or keeps it until attached; it is sent again until the
    /// session confirms it.
    fn send_input(&mut self, input: Vec<u8>, typed: bool) {
        let offset = self.input_total;
        if typed {
            // Shown first: the user sees the key before anything else happens.
            let rtt = self.rtt_ms();
            let _ = self.predictor.input(&mut self.stdout, &input, offset, rtt);
        }
        self.input_total += input.len() as u64;
        self.unacked.extend(&input);
        if self.is_attached() {
            if let Some(connection) = &mut self.connection {
                connection.send(&ClientMessage::Input {
                    offset,
                    data: input.clone(),
                });
            }
        }
        self.poll_link();
    }

    /// The round trip to the session, when known.
    fn rtt_ms(&self) -> Option<f64> {
        match &self.link {
            Some(link) if link.is_established() && link.rtt.has_sample() => {
                Some(link.rtt.srtt_ms())
            }
            _ => self.ssh_rtt_ms,
        }
    }

    /// Shows a status line, taking predictions back first; the model of the screen does not
    /// know about the line, so predicting waits until the screen is redrawn.
    fn notice(&mut self, message: &str) {
        let _ = self.predictor.lost_sync(&mut self.stdout);
        let _ = self.stdout.flush();
        self.frontend.notice(message);
    }

    /// The focus count to send over UDP, when the daemon understands it.
    fn focus_state(&self) -> Option<u32> {
        self.features
            .iter()
            .any(|name| name == feature::FOCUS)
            .then_some(self.focus_count)
    }

    fn client_state(&mut self) -> (u64, u64, Vec<u8>, u16, u16) {
        let (cols, rows) = self.frontend.size();
        let input_offset = self.input_total - self.unacked.len() as u64;
        let unacked: Vec<u8> = self.unacked.iter().copied().collect();
        (
            self.next_output.unwrap_or(0),
            input_offset,
            unacked,
            cols,
            rows,
        )
    }

    /// Lets the UDP link send what is due.
    fn poll_link(&mut self) {
        if self.link.is_none() {
            return;
        }
        let wants_echo = self.predictor.wants_echo();
        let focus = self.focus_state();
        let (next_output, input_offset, unacked, cols, rows) = self.client_state();
        if let Some(link) = &mut self.link {
            link.poll(
                Instant::now(),
                &ClientState {
                    next_output,
                    input_offset,
                    unacked_input: &unacked,
                    cols,
                    rows,
                    wants_echo,
                    focus,
                },
            );
        }
    }

    fn handle_server_message(&mut self, message: ServerMessage) -> Result<()> {
        match message {
            ServerMessage::Attached(attached) => {
                let udp = attached.udp.clone();
                // Ferry adopts the session's integrated shell: it learns the shell's id, then
                // gets the integration's messages, before the output.
                if let Some(integration) = &attached.integration {
                    if let Ok(replay) =
                        base64::engine::general_purpose::STANDARD.decode(&integration.replay)
                    {
                        crate::trace!("C adopting integrated shell {}", integration.session_id);
                        let _ = self.predictor.lost_sync(&mut self.stdout);
                        let adopt = format!(
                            "\x1b]6973;adopt={}{}\x07",
                            integration.session_id,
                            if integration.running { ";running" } else { "" }
                        );
                        let _ = self.stdout.write_all(adopt.as_bytes());
                        let _ = self.stdout.write_all(&replay);
                        let _ = self.stdout.flush();
                    }
                }
                if let Some(connection) = &mut self.connection {
                    connection.attached = true;
                    connection.features = attached.features.clone();
                }
                self.features = attached.features.clone();
                // The session takes this terminal's size now: what it draws again for it is
                // shown at once (see `OutputHold`).
                self.hold.start(Instant::now());
                let was_disconnected = self.disconnected_since.take().is_some();
                self.reconnect_delay = Duration::from_millis(500);
                if self.next_output.is_none() || attached.truncated {
                    self.next_output = Some(attached.output_offset);
                }
                self.output_acked = self.next_output.unwrap_or(0);
                // Send again whatever input the session has not received.
                self.trim_unacked(attached.input_received);
                if !self.unacked.is_empty() {
                    let offset = self.input_total - self.unacked.len() as u64;
                    let data: Vec<u8> = self.unacked.iter().copied().collect();
                    if let Some(connection) = &mut self.connection {
                        connection.send(&ClientMessage::Input { offset, data });
                    }
                }
                if attached.created {
                    if let Some(command) = self.options.start_command.take() {
                        self.send_input(format!("{command}\r").into_bytes(), false);
                    }
                }
                if was_disconnected {
                    self.reconnected_notice();
                    self.send_size(true);
                }
                if let Some(offer) = udp {
                    self.adopt_udp_offer(&offer);
                }
                // Files may have waited for this device while it was away.
                if attached.has_feature(feature::INBOX) {
                    self.fetch_outbox();
                }
            }
            ServerMessage::Output { offset, data } => {
                self.show_output(offset, &data)?;
                self.ack_output_over_ssh(false);
            }
            ServerMessage::Skipped { from, to, data } => {
                self.show_skip(from, to, &data)?;
                self.ack_output_over_ssh(true);
            }
            ServerMessage::EchoAck { input, output } => {
                self.echo = EchoAck { input, output };
                // The predictor has seen the output written so far, not what is held back.
                let next = self.next_output.unwrap_or(0) - self.hold.held_len();
                self.predictor.echo_ack(&mut self.stdout, self.echo, next)?;
            }
            ServerMessage::InputAck { received } => self.trim_unacked(received),
            ServerMessage::Pong => {
                if let Some(sent) = self.ping_sent.take() {
                    let sample = sent.elapsed().as_secs_f64() * 1000.0;
                    self.ssh_rtt_ms = Some(match self.ssh_rtt_ms {
                        Some(rtt) => 0.875 * rtt + 0.125 * sample,
                        None => sample,
                    });
                }
            }
            ServerMessage::OutboxChanged => self.fetch_outbox(),
            ServerMessage::Sessions(_)
            | ServerMessage::History(_)
            | ServerMessage::Info(_)
            | ServerMessage::Receivers(_) => {}
            ServerMessage::Exited { .. } => {}
            ServerMessage::Error(message) => {
                self.notice(&message);
            }
        }
        Ok(())
    }

    /// Writes output that starts at `offset`, leaving out what was shown already.
    fn show_output(&mut self, offset: u64, data: &[u8]) -> io::Result<()> {
        let next = self.next_output.unwrap_or(offset);
        let end = offset + data.len() as u64;
        if end > next {
            let skip = next.saturating_sub(offset) as usize;
            let fresh = &data[skip.min(data.len())..];
            let stripped;
            let fresh = match &mut self.integration_stripper {
                Some(stripper) => {
                    stripped = stripper.strip(fresh);
                    &stripped[..]
                }
                None => fresh,
            };
            if self.hold.is_holding() {
                self.hold.push(fresh, Instant::now());
            } else {
                self.alt_screen.observe(fresh);
                self.predictor.output(&mut self.stdout, fresh)?;
            }
            self.next_output = Some(end);
        }
        Ok(())
    }

    /// Writes the output held back after attaching or a size change, and stops holding.
    fn release_held_output(&mut self) -> io::Result<()> {
        let held = self.hold.release();
        if !held.is_empty() {
            self.alt_screen.observe(&held);
            self.predictor.output(&mut self.stdout, &held)?;
        }
        Ok(())
    }

    /// The output `[from, to)` was skipped after Ctrl-C; `replacement` keeps the terminal's
    /// state as the output would have left it.
    fn show_skip(&mut self, from: u64, to: u64, replacement: &[u8]) -> io::Result<()> {
        let next = self.next_output.unwrap_or(from);
        if to <= next {
            return Ok(());
        }
        // What came before the skip goes first.
        self.release_held_output()?;
        // The skipped output never reaches the model of the screen.
        self.predictor.lost_sync(&mut self.stdout)?;
        self.stdout.write_all(replacement)?;
        self.alt_screen.observe(replacement);
        self.next_output = Some(to);
        let skipped = to - next.max(from);
        let total = self.skipped.map_or(0, |(total, _)| total) + skipped;
        self.skipped = Some((total, Instant::now()));
        Ok(())
    }

    /// Says how much output was skipped, once skipping has stopped for a moment.
    fn skipped_notice(&mut self) {
        let Some((total, last)) = self.skipped else {
            return;
        };
        if last.elapsed() < Duration::from_millis(300) {
            return;
        }
        self.skipped = None;
        if total == 0 || self.alt_screen.is_active() {
            return;
        }
        self.notice(&format!(
            "{} ({})",
            text(
                "Skipped output to catch up; `ferry-remote history` has it",
                "已跳过积压的输出以跟上最新内容；可用 `ferry-remote history` 查看"
            ),
            human_bytes(total)
        ));
    }

    /// Tells the daemon over SSH how much output arrived, so that it sends more.
    fn ack_output_over_ssh(&mut self, now: bool) {
        let Some(next) = self.next_output else {
            return;
        };
        let Some(connection) = &mut self.connection else {
            return;
        };
        if !connection.attached || !connection.has(feature::FLOW) || next <= self.output_acked {
            return;
        }
        let due = now
            || next - self.output_acked >= OUTPUT_ACK_BYTES
            || self.output_acked_at.elapsed() >= OUTPUT_ACK_INTERVAL;
        if due {
            connection.send(&ClientMessage::OutputAck { received: next });
            self.output_acked = next;
            self.output_acked_at = Instant::now();
        }
    }

    /// Starts using the UDP channel the daemon opened, unless UDP already works.
    fn adopt_udp_offer(&mut self, offer: &UdpOffer) {
        if self.udp_failed {
            return;
        }
        if let Some(link) = &self.link {
            if link
                .last_heard
                .is_some_and(|heard| heard.elapsed() < Duration::from_secs(2))
            {
                // UDP came back while SSH was connecting: keep it.
                self.connection = None;
                return;
            }
        }
        let Some(key) = base64::engine::general_purpose::STANDARD
            .decode(&offer.key)
            .ok()
            .and_then(|key| ChannelKey::from_bytes(&key))
        else {
            return;
        };
        let mut hosts: Vec<IpAddr> = Vec::new();
        if let Some(ip) = self.remote_info.as_ref().and_then(RemoteInfo::server_ip) {
            hosts.push(ip);
        }
        for ip in self.transport.host_addresses() {
            if !hosts.contains(&ip) {
                hosts.push(ip);
            }
        }
        if hosts.is_empty() {
            return;
        }
        // One address family per socket: the first address's.
        let v6 = hosts[0].is_ipv6();
        let candidates: Vec<SocketAddr> = hosts
            .into_iter()
            .filter(|ip| ip.is_ipv6() == v6)
            .map(|ip| SocketAddr::new(ip, offer.port))
            .collect();
        let events = self.events.clone();
        let deliver = Arc::new(move |event: LinkEvent| events.send(Event::Link(event)).is_ok());
        let generation = self.next_generation;
        self.next_generation += 1;
        match UdpLink::new(
            offer.channel,
            key,
            candidates,
            generation * 1_000_000,
            deliver,
        ) {
            Ok(link) => {
                self.link = Some(link);
                // A new channel counts from 0.
                self.inbox.udp_count = 0;
                self.poll_link();
            }
            Err(_) => self.udp_failed = true,
        }
    }

    fn handle_datagram(&mut self, from: SocketAddr, bytes: &[u8]) -> Result<()> {
        let now = Instant::now();
        let Some(link) = &mut self.link else {
            return Ok(());
        };
        let was_established = link.is_established();
        let Some(received) = link.receive(from, bytes, now) else {
            return Ok(());
        };
        let packet = match received {
            Received::Packet(packet) => packet,
            Received::UnknownChannel => {
                crate::trace!("C unknown channel");
                // The daemon forgot the channel: attach again over SSH now.
                self.link = None;
                if self.connection.is_none() {
                    self.reconnect_at = now;
                    self.reconnect_delay = Duration::from_millis(500);
                }
                return Ok(());
            }
        };
        if !was_established {
            crate::trace!("C udp established");
            // UDP works: SSH is no longer needed.
            self.connection = None;
            if !self.udp_worked {
                self.udp_worked = true;
                self.transport.note_udp_working();
            }
            self.report_link(LinkState::Up);
        }
        if self.disconnected_since.take().is_some() {
            self.reconnected_notice();
        }
        self.handle_udp_packet(packet, now)?;
        self.poll_link();
        Ok(())
    }

    fn handle_udp_packet(&mut self, packet: ServerPacket, now: Instant) -> Result<()> {
        crate::trace!(
            "C rx in={} seg={:?} next={:?}",
            packet.input_received,
            packet.segment.as_ref().map(|segment| (
                segment.start,
                segment.end,
                segment.skip,
                segment.payload.len()
            )),
            self.next_output
        );
        self.trim_unacked(packet.input_received);
        if packet.echo.input > self.echo.input || packet.echo.output > self.echo.output {
            self.echo = packet.echo;
        }
        if let Some(segment) = packet.segment {
            let next = self.next_output.unwrap_or(segment.start);
            if self.next_output.is_none() {
                self.next_output = Some(next);
            }
            let ready = match &mut self.link {
                Some(link) => link.accept_segment(segment, next, now),
                None => Vec::new(),
            };
            for segment in ready {
                self.show_segment(&segment)?;
            }
        }
        // The predictor has seen the output written so far, not what is held back.
        let next = self.next_output.unwrap_or(0) - self.hold.held_len();
        self.predictor.echo_ack(&mut self.stdout, self.echo, next)?;
        if let Some(exit) = packet.exit {
            self.pending_exit = Some(exit);
        }
        if let Some(count) = packet.outbox {
            if count > self.inbox.udp_count {
                self.inbox.udp_count = count;
                self.fetch_outbox();
            }
        }
        Ok(())
    }

    fn show_segment(&mut self, segment: &Segment) -> io::Result<()> {
        let Some(data) = segment.data() else {
            return Ok(());
        };
        if segment.skip {
            self.show_skip(segment.start, segment.end, &data)
        } else {
            self.show_output(segment.start, &data)
        }
    }

    /// The session ended and all its output arrived.
    fn finished_exit(&self) -> Option<Outcome> {
        let (code, end) = self.pending_exit?;
        (self.next_output.unwrap_or(0) >= end).then_some(Outcome::Exited(code))
    }

    fn trim_unacked(&mut self, received: u64) {
        let unacked_start = self.input_total - self.unacked.len() as u64;
        let confirmed = received.saturating_sub(unacked_start) as usize;
        self.unacked.drain(..confirmed.min(self.unacked.len()));
    }

    /// Tells the session the terminal's size. `redraw` makes a full-screen program draw
    /// itself again, by changing the size briefly.
    fn send_size(&mut self, redraw: bool) {
        if let Some(link) = &mut self.link {
            link.nudge(Instant::now());
        }
        let (cols, rows) = self.frontend.size();
        let Some(connection) = &mut self.connection else {
            return;
        };
        if redraw && self.alt_screen.is_active() && rows > 1 {
            connection.send(&ClientMessage::Resize {
                cols,
                rows: rows - 1,
            });
        }
        connection.send(&ClientMessage::Resize { cols, rows });
    }

    fn connection_lost(&mut self) {
        self.connection = None;
        if self.udp_established() {
            // UDP carries the session; SSH was only a fallback.
            self.reconnect_at = Instant::now() + SSH_FALLBACK_AFTER;
            return;
        }
        if self.disconnected_since.is_none() {
            self.disconnected_since = Some(Instant::now());
        }
        self.reconnect_at = Instant::now() + self.reconnect_delay;
        self.reconnect_delay = (self.reconnect_delay * 2).min(MAX_RECONNECT_DELAY);
    }

    /// UDP did not get through: remembers the host, to offer to let UDP through its firewall
    /// the next time, and says so once.
    fn udp_blocked_notice(&mut self) {
        if self.udp_worked || self.udp_blocked_noted {
            return;
        }
        self.udp_blocked_noted = true;
        let command = self.transport.note_udp_blocked();
        if self.alt_screen.is_active() {
            return;
        }
        let Some(command) = command else {
            return;
        };
        self.notice(text(
            &format!("UDP does not get through, staying on SSH. Next time Ferry connects here it offers to let UDP through the host's firewall; or run: {command}"),
            &format!("UDP 不通，继续使用 SSH。下次连接这台主机时会询问是否在远端防火墙放行 UDP；也可以运行：{command}"),
        ));
    }

    /// Mirrors the clipboard folder to the host in the background, or again once the mirroring
    /// under way is done (it may have missed what changed since it started).
    fn sync_clipboard(&mut self) {
        if self.clipboard.running {
            self.clipboard.again = true;
            return;
        }
        let (Some(local_dir), Some(worker), Some(info)) = (
            self.clipboard.local_dir.clone(),
            self.worker_path.as_ref(),
            self.remote_info.as_ref(),
        ) else {
            self.clipboard.pastes.clear();
            return;
        };
        let command = info.worker_command(worker, &["clipboard-sync"]);
        let transport = self.transport.clone();
        let events = self.events.clone();
        self.clipboard.running = true;
        self.clipboard.again = false;
        thread::spawn(move || {
            let result = transport
                .sync_clipboard(&command, &local_dir)
                .map_err(|error| format!("{error:#}"));
            let _ = events.send(Event::ClipboardSynced(result));
        });
    }

    /// Fetches the files waiting on the host for this device in the background, or again once
    /// the fetch under way is done (it may have missed what was sent since it started).
    fn fetch_outbox(&mut self) {
        if self.inbox.running {
            self.inbox.again = true;
            return;
        }
        let (Some((dir, device)), Some(worker), Some(info)) = (
            self.inbox.target.clone(),
            self.worker_path.as_ref(),
            self.remote_info.as_ref(),
        ) else {
            return;
        };
        let command = info.worker_command(worker, &["outbox-fetch"]);
        let transport = self.transport.clone();
        let events = self.events.clone();
        self.inbox.running = true;
        self.inbox.again = false;
        self.inbox.retry_at = None;
        thread::spawn(move || {
            let result = transport
                .fetch_outbox(&command, &dir, &device)
                .map_err(|error| format!("{error:#}"));
            let _ = events.send(Event::OutboxFetched(result));
        });
    }

    fn outbox_fetched(&mut self, result: std::result::Result<usize, String>) {
        self.inbox.running = false;
        crate::trace!("C outbox fetched: {result:?}");
        match result {
            Ok(_) => {
                self.inbox.retry_delay = INBOX_RETRY_FIRST;
                if self.inbox.again {
                    self.fetch_outbox();
                }
            }
            Err(_) => {
                // Tried again while attached; what is sent meanwhile is fetched then too.
                self.inbox.again = false;
                self.inbox.retry_at = Some(Instant::now() + self.inbox.retry_delay);
                self.inbox.retry_delay = (self.inbox.retry_delay * 2).min(INBOX_RETRY_MAX);
            }
        }
    }

    fn clipboard_synced(&mut self, result: std::result::Result<(), String>) {
        self.clipboard.running = false;
        crate::trace!("C clipboard synced: {result:?}");
        if self.clipboard.again {
            // Pastes asked for meanwhile wait for a mirroring that has their files.
            self.sync_clipboard();
            return;
        }
        let pastes = std::mem::take(&mut self.clipboard.pastes);
        match result {
            Ok(()) => {
                let Some((home, is_windows)) = self
                    .remote_info
                    .as_ref()
                    .map(|info| (info.home.clone(), info.is_windows()))
                else {
                    return;
                };
                for names in pastes {
                    let paths = clipboard::host_paths(&home, is_windows, &names);
                    self.send_input(paths.into_bytes(), false);
                }
            }
            Err(error) => {
                if !pastes.is_empty() && !self.alt_screen.is_active() {
                    self.notice(&format!(
                        "{}: {error}",
                        text(
                            "Could not copy the pasted files to the host",
                            "未能把粘贴的文件复制到远程主机"
                        )
                    ));
                }
            }
        }
    }

    fn reconnected_notice(&mut self) {
        if self.notice_shown && !self.alt_screen.is_active() && !self.shows_link_state {
            self.notice(text("Reconnected.", "已重新连接。"));
        }
        self.notice_shown = false;
    }

    fn tick(&mut self) {
        let now = Instant::now();
        if self.inbox.retry_at.is_some_and(|at| now >= at)
            && (self.is_attached() || self.udp_established())
        {
            self.fetch_outbox();
        }
        if self.frontend.take_window_change() {
            let (cols, rows) = self.frontend.size();
            let _ = self.predictor.resize(&mut self.stdout, cols, rows);
            if self.is_attached() || self.udp_established() {
                self.hold.start(now);
                self.send_size(false);
            }
        }
        if self
            .hold
            .deadline()
            .is_some_and(|release_at| now >= release_at)
        {
            let _ = self.release_held_output();
        }
        let _ = self.predictor.expire(&mut self.stdout);
        self.ack_output_over_ssh(false);
        self.poll_link();
        self.skipped_notice();

        // UDP that never answered is given up for this connection.
        let gave_up = self.link.as_ref().is_some_and(|link| {
            !link.is_established()
                && link.age() >= UDP_SETUP_LIMIT
                && self
                    .connection
                    .as_ref()
                    .is_some_and(|connection| connection.attached)
        });
        if gave_up {
            crate::trace!("C udp gave up");
            self.link = None;
            self.udp_failed = true;
            self.udp_blocked_notice();
        }

        let udp_silence = self.udp_silence(now);
        if self.udp_established() {
            // Over UDP, SSH only comes in when UDP stays silent for long.
            if udp_silence.is_zero() {
                self.ssh_fallback_delay = SSH_FALLBACK_AFTER;
            } else if udp_silence >= SSH_FALLBACK_AFTER
                && self.connection.is_none()
                && now >= self.reconnect_at
            {
                self.udp_failed = false;
                let _ = self.open_connection(true);
                self.reconnect_at = now + self.ssh_fallback_delay;
                self.ssh_fallback_delay = (self.ssh_fallback_delay * 2).min(MAX_SSH_FALLBACK_DELAY);
            }
            if let Some(connection) = &self.connection {
                if connection.opened.elapsed() >= Duration::from_secs(20) && !connection.attached {
                    self.connection = None;
                }
            }
        } else {
            match &mut self.connection {
                Some(connection) if connection.attached => {
                    if self.last_ping.elapsed() >= PING_INTERVAL {
                        self.last_ping = Instant::now();
                        self.ping_sent = Some(Instant::now());
                        if !connection.send(&ClientMessage::Ping) {
                            self.connection_lost();
                            return;
                        }
                    }
                    if self.last_heard.elapsed() >= SILENCE_LIMIT {
                        self.connection_lost();
                    }
                }
                Some(connection) => {
                    // Still connecting: give up on attempts that hang.
                    if connection.opened.elapsed() >= Duration::from_secs(20) {
                        self.connection_lost();
                    }
                }
                None => {
                    if now >= self.reconnect_at {
                        self.last_heard = Instant::now();
                        self.udp_failed = false;
                        if self.open_connection(true).is_err() {
                            self.connection_lost();
                        }
                    }
                }
            }
        }

        // Silence longer than a ping round trip means the network is probably gone, even
        // before the connection is given up on.
        let seems_lost = if self.udp_established() {
            udp_silence >= NOTICE_DELAY
        } else {
            self.disconnected_since
                .is_some_and(|since| since.elapsed() >= NOTICE_DELAY)
                || (self.is_attached() && self.last_heard.elapsed() >= PING_INTERVAL + NOTICE_DELAY)
        };
        if seems_lost {
            if self.disconnected_since.is_none() {
                self.disconnected_since = Some(Instant::now());
            }
            if !self.notice_shown && !self.alt_screen.is_active() && !self.shows_link_state {
                self.notice(text(
                    "Connection lost, reconnecting… (Ctrl-^ . to detach)",
                    "连接中断，正在重连…（按 Ctrl-^ 再按 . 可断开）",
                ));
                self.notice_shown = true;
            }
            self.report_link(LinkState::Down);
        } else if self.udp_established()
            || (self.disconnected_since.is_none() && self.is_attached())
        {
            if self.udp_established() && self.disconnected_since.take().is_some() {
                self.reconnected_notice();
            }
            self.report_link(LinkState::Up);
        }
    }

    /// How long UDP has been silent while an answer was expected.
    fn udp_silence(&mut self, now: Instant) -> Duration {
        if self.link.is_none() {
            return Duration::ZERO;
        }
        let wants_echo = self.predictor.wants_echo();
        let focus = self.focus_state();
        let (next_output, input_offset, unacked, cols, rows) = self.client_state();
        self.link.as_ref().map_or(Duration::ZERO, |link| {
            link.silence(
                now,
                &ClientState {
                    next_output,
                    input_offset,
                    unacked_input: &unacked,
                    cols,
                    rows,
                    wants_echo,
                    focus,
                },
            )
        })
    }

    /// Tells the terminal the link state when it changed.
    fn report_link(&mut self, state: LinkState) {
        if self.reported_link != Some(state) {
            self.reported_link = Some(state);
            let _ = self.stdout.flush();
            self.frontend
                .report_link_state(state, &self.options.session);
        }
    }
}

/// A byte count for people: `512 B`, `40 KB`, `6.2 MB`.
fn human_bytes(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

#[cfg(test)]
#[path = "client_tests.rs"]
mod tests;
