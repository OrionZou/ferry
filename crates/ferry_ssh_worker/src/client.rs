//! Attaching the local terminal to a remote session, and keeping it attached across network
//! interruptions.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{self, Read, Write};
use std::process::{Child, ChildStdin, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{bail, Context as _, Result};

use crate::protocol::{
    write_frame, AttachRequest, ClientMessage, Hello, Request, ServerMessage, PROTOCOL_VERSION,
};
use crate::remote::{self, SshTarget};
use crate::terminal::{
    self, notice, report_link_state, text, AltScreenTracker, Input, LinkState, Output, RawMode,
};

/// How often the client checks that the connection still works.
const PING_INTERVAL: Duration = Duration::from_secs(3);
/// Without any message from the remote host for this long, the connection counts as lost.
const SILENCE_LIMIT: Duration = Duration::from_secs(10);
/// How long to wait before saying that the connection is being restored.
const NOTICE_DELAY: Duration = Duration::from_millis(1500);
const MAX_RECONNECT_DELAY: Duration = Duration::from_secs(10);

/// Ctrl-^, which starts an escape: `.` then detaches, a second Ctrl-^ sends one.
const ESCAPE: u8 = 0x1e;

pub struct AttachOptions {
    pub target: SshTarget,
    pub session: String,
    /// How many bytes of earlier output to show when attaching to an existing session.
    pub history_bytes: u64,
    /// Where a newly started session's shell starts.
    pub cwd: Option<String>,
    /// A command that a newly started session's shell runs first, as if typed.
    pub start_command: Option<String>,
}

enum Event {
    Stdin(Vec<u8>),
    StdinClosed,
    Server(u64, ServerMessage),
    Lost(u64),
}

struct Connection {
    generation: u64,
    child: Child,
    writer: ChildStdin,
    attached: bool,
    opened: Instant,
}

impl Connection {
    fn send(&mut self, message: &ClientMessage) -> bool {
        write_frame(&mut self.writer, &message.encode()).is_ok()
    }
}

impl Drop for Connection {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

struct Client {
    options: AttachOptions,
    /// The remote command that runs the worker's proxy.
    proxy_command: String,
    client_id: String,
    events: Sender<Event>,
    connection: Option<Connection>,
    next_generation: u64,
    /// The offset of the next output byte expected; `None` until first attached.
    next_output: Option<u64>,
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
    stdout: Output,
}

enum Outcome {
    Exited(i32),
    Detached,
}

/// Attaches to the session and returns the exit code to end with.
pub fn attach(options: AttachOptions) -> Result<i32> {
    let info = remote::probe(&options.target, false)?;
    let worker = remote::ensure_worker(&options.target, &info, false)?;
    let proxy_command = info.worker_command(&worker, &["proxy"]);

    let (events, receiver) = mpsc::channel();
    let mut client = Client {
        options,
        proxy_command,
        client_id: random_id(),
        events,
        connection: None,
        next_generation: 1,
        next_output: None,
        input_total: 0,
        unacked: VecDeque::new(),
        escape_pending: false,
        last_heard: Instant::now(),
        last_ping: Instant::now(),
        disconnected_since: None,
        reconnect_at: Instant::now(),
        reconnect_delay: Duration::from_millis(500),
        notice_shown: false,
        reported_link: None,
        alt_screen: AltScreenTracker::default(),
        stdout: Output::stdout()?,
    };

    // The first connection may ask for a password, so the terminal is still in normal mode.
    client.open_connection(false)?;
    client.wait_for_first_attach(&receiver)?;

    let raw_mode = RawMode::enter()?;
    terminal::watch_window_changes();
    spawn_stdin_reader(client.events.clone());
    let outcome = client.run(&receiver);
    report_link_state(LinkState::Off);
    drop(raw_mode);
    match outcome? {
        Outcome::Exited(code) => Ok(code),
        Outcome::Detached => {
            eprintln!(
                "[ferry-ssh-worker] {}",
                text(
                    &format!(
                        "Detached. Session \"{}\" keeps running.",
                        client.options.session
                    ),
                    &format!("已断开，会话“{}”仍在运行。", client.options.session),
                )
            );
            Ok(0)
        }
    }
}

fn random_id() -> String {
    let mut bytes = [0u8; 8];
    if File::open("/dev/urandom")
        .and_then(|mut file| file.read_exact(&mut bytes))
        .is_err()
    {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or_default();
        bytes = ((nanos as u64) ^ u64::from(std::process::id())).to_le_bytes();
    }
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

fn spawn_stdin_reader(events: Sender<Event>) {
    thread::spawn(move || {
        let mut stdin = Input::stdin();
        let mut buffer = [0u8; 4096];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => {
                    let _ = events.send(Event::StdinClosed);
                    return;
                }
                Ok(n) => {
                    if events.send(Event::Stdin(buffer[..n].to_vec())).is_err() {
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    let _ = events.send(Event::StdinClosed);
                    return;
                }
            }
        }
    });
}

fn locale_env() -> Vec<(String, String)> {
    let mut env = Vec::new();
    for key in [
        "TERM",
        "COLORTERM",
        "LANG",
        "LC_ALL",
        "LC_CTYPE",
        "TERM_PROGRAM",
    ] {
        if let Ok(value) = std::env::var(key) {
            if !value.is_empty() {
                env.push((key.to_owned(), value));
            }
        }
    }
    if !env.iter().any(|(key, _)| key == "TERM") {
        env.push(("TERM".to_owned(), "xterm-256color".to_owned()));
    }
    env
}

impl Client {
    /// Starts `ssh` to the remote proxy and sends the attach request.
    fn open_connection(&mut self, batch: bool) -> Result<()> {
        let generation = self.next_generation;
        self.next_generation += 1;
        let mut options = vec![
            "-T",
            "-o",
            "ServerAliveInterval=3",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            "ConnectTimeout=10",
        ];
        if batch {
            options.extend(["-o", "BatchMode=yes"]);
        }
        let mut child = self
            .options
            .target
            .command(&options, &self.proxy_command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if batch {
                Stdio::null()
            } else {
                Stdio::inherit()
            })
            .spawn()
            .with_context(|| format!("could not run {}", self.options.target.program))?;
        let mut stdout = child.stdout.take().expect("stdout is piped");
        let writer = child.stdin.take().expect("stdin is piped");
        let events = self.events.clone();
        thread::spawn(move || loop {
            match ServerMessage::read_from(&mut stdout) {
                Ok(message) => {
                    if events.send(Event::Server(generation, message)).is_err() {
                        return;
                    }
                }
                Err(_) => {
                    let _ = events.send(Event::Lost(generation));
                    return;
                }
            }
        });

        let (cols, rows) = terminal::size();
        let mut connection = Connection {
            generation,
            child,
            writer,
            attached: false,
            opened: Instant::now(),
        };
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
                env: locale_env(),
            }),
        });
        connection.send(&hello);
        self.connection = Some(connection);
        Ok(())
    }

    fn wait_for_first_attach(&mut self, receiver: &Receiver<Event>) -> Result<()> {
        loop {
            match receiver.recv()? {
                Event::Server(_, ServerMessage::Error(message)) => bail!("{message}"),
                Event::Server(_, message @ ServerMessage::Attached(_)) => {
                    self.handle_server_message(message)?;
                    return Ok(());
                }
                Event::Server(..) => {}
                Event::Lost(_) => bail!(
                    "{}",
                    text(
                        "Could not connect to the remote host.",
                        "无法连接到远程主机。"
                    )
                ),
                Event::Stdin(_) | Event::StdinClosed => {}
            }
        }
    }

    fn run(&mut self, receiver: &Receiver<Event>) -> Result<Outcome> {
        loop {
            match receiver.recv_timeout(Duration::from_millis(100)) {
                Ok(Event::Stdin(bytes)) => {
                    if self.handle_stdin(&bytes) {
                        return Ok(Outcome::Detached);
                    }
                }
                Ok(Event::StdinClosed) => {}
                Ok(Event::Server(generation, message)) => {
                    if self.is_current(generation) {
                        // Refused while attaching again, as when the session has ended.
                        if let ServerMessage::Error(message) = &message {
                            if !self.is_attached() {
                                bail!("{message}");
                            }
                        }
                        self.last_heard = Instant::now();
                        // A connection that went silent answered again.
                        if self.is_attached() && self.disconnected_since.take().is_some() {
                            if self.notice_shown && !self.alt_screen.is_active() {
                                notice(text("Reconnected.", "已重新连接。"));
                            }
                            self.notice_shown = false;
                        }
                        if let ServerMessage::Exited { code } = message {
                            return Ok(Outcome::Exited(code));
                        }
                        self.handle_server_message(message)?;
                    }
                }
                Ok(Event::Lost(generation)) => {
                    if self.is_current(generation) {
                        self.connection_lost();
                    }
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => bail!("event channel closed"),
            }
            self.tick();
        }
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

    /// Handles typed bytes. Returns whether the user asked to detach.
    fn handle_stdin(&mut self, bytes: &[u8]) -> bool {
        let mut input = Vec::with_capacity(bytes.len());
        for &byte in bytes {
            if self.escape_pending {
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
        self.send_input(input);
        false
    }

    /// Sends input to the session, or keeps it until attached; it is sent again until the
    /// session confirms it.
    fn send_input(&mut self, input: Vec<u8>) {
        let offset = self.input_total;
        self.input_total += input.len() as u64;
        self.unacked.extend(&input);
        if self.is_attached() {
            if let Some(connection) = &mut self.connection {
                connection.send(&ClientMessage::Input {
                    offset,
                    data: input,
                });
            }
        }
    }

    fn handle_server_message(&mut self, message: ServerMessage) -> Result<()> {
        match message {
            ServerMessage::Attached(attached) => {
                if let Some(connection) = &mut self.connection {
                    connection.attached = true;
                }
                let was_disconnected = self.disconnected_since.take().is_some();
                self.reconnect_delay = Duration::from_millis(500);
                if self.next_output.is_none() || attached.truncated {
                    self.next_output = Some(attached.output_offset);
                }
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
                        self.send_input(format!("{command}\r").into_bytes());
                    }
                }
                if was_disconnected {
                    if self.notice_shown && !self.alt_screen.is_active() {
                        notice(text("Reconnected.", "已重新连接。"));
                    }
                    self.notice_shown = false;
                    self.send_size(true);
                }
            }
            ServerMessage::Output { offset, data } => {
                let next = self.next_output.unwrap_or(offset);
                let end = offset + data.len() as u64;
                if end > next {
                    let skip = next.saturating_sub(offset) as usize;
                    let fresh = &data[skip..];
                    self.alt_screen.observe(fresh);
                    self.stdout.write_all(fresh)?;
                    self.next_output = Some(end);
                }
            }
            ServerMessage::InputAck { received } => self.trim_unacked(received),
            ServerMessage::Pong
            | ServerMessage::Sessions(_)
            | ServerMessage::History(_)
            | ServerMessage::Info(_) => {}
            ServerMessage::Exited { .. } => {}
            ServerMessage::Error(message) => {
                notice(&message);
            }
        }
        Ok(())
    }

    fn trim_unacked(&mut self, received: u64) {
        let unacked_start = self.input_total - self.unacked.len() as u64;
        let confirmed = received.saturating_sub(unacked_start) as usize;
        self.unacked.drain(..confirmed.min(self.unacked.len()));
    }

    /// Tells the session the terminal's size. `redraw` makes a full-screen program draw
    /// itself again, by changing the size briefly.
    fn send_size(&mut self, redraw: bool) {
        let (cols, rows) = terminal::size();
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
        if self.disconnected_since.is_none() {
            self.disconnected_since = Some(Instant::now());
        }
        self.reconnect_at = Instant::now() + self.reconnect_delay;
        self.reconnect_delay = (self.reconnect_delay * 2).min(MAX_RECONNECT_DELAY);
    }

    fn tick(&mut self) {
        if terminal::take_window_change() && self.is_attached() {
            self.send_size(false);
        }
        match &mut self.connection {
            Some(connection) if connection.attached => {
                if self.last_ping.elapsed() >= PING_INTERVAL {
                    self.last_ping = Instant::now();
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
                if Instant::now() >= self.reconnect_at {
                    self.last_heard = Instant::now();
                    if self.open_connection(true).is_err() {
                        self.connection_lost();
                    }
                }
            }
        }
        // Silence longer than a ping round trip means the network is probably gone, even
        // before the connection is given up on.
        let seems_lost = self
            .disconnected_since
            .is_some_and(|since| since.elapsed() >= NOTICE_DELAY)
            || (self.is_attached() && self.last_heard.elapsed() >= PING_INTERVAL + NOTICE_DELAY);
        if seems_lost {
            if self.disconnected_since.is_none() {
                self.disconnected_since = Some(Instant::now());
            }
            if !self.notice_shown && !self.alt_screen.is_active() {
                notice(text(
                    "Connection lost, reconnecting… (Ctrl-^ . to detach)",
                    "连接中断，正在重连…（按 Ctrl-^ 再按 . 可断开）",
                ));
                self.notice_shown = true;
            }
            self.report_link(LinkState::Down);
        } else if self.disconnected_since.is_none() && self.is_attached() {
            self.report_link(LinkState::Up);
        }
    }

    /// Tells the terminal the link state when it changed.
    fn report_link(&mut self, state: LinkState) {
        if self.reported_link != Some(state) {
            self.reported_link = Some(state);
            report_link_state(state);
        }
    }
}
