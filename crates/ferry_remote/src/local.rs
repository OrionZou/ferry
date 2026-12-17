//! The command line's side of [`crate::client`]: the `ssh` program as the transport and the
//! local terminal as the frontend.

use std::io::{self, Read as _};
use std::net::{IpAddr, ToSocketAddrs as _};
use std::path::Path;
use std::process::{Child, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;

use anyhow::{Context as _, Result};

use crate::client::{Frontend, ProcessHandle, RemoteProcess, SessionControl, Stage, Transport};
use crate::remote::{self, RemoteInfo, SshTarget};
use crate::terminal::{self, Input, LinkState};
use crate::{clipboard, firewall};

/// The first connection: how long ssh may take to reach the host (see
/// [`crate::client`]'s retries).
const FIRST_CONNECT_TIMEOUT: &str = "ConnectTimeout=5";

/// Runs `ssh` for each connection.
pub struct SshTransport {
    target: SshTarget,
    /// Addresses of the host from the SSH configuration, looked up in the background.
    resolved_hosts: Arc<Mutex<Vec<IpAddr>>>,
}

impl SshTransport {
    /// `hostname` is the host name ssh connects to, looked up for reaching the daemon over
    /// UDP.
    pub fn new(target: SshTarget, hostname: Option<String>) -> Self {
        let resolved_hosts = Arc::new(Mutex::new(Vec::new()));
        if let Some(hostname) = hostname {
            let resolved = resolved_hosts.clone();
            thread::spawn(move || {
                if let Ok(addresses) = (hostname.as_str(), 0).to_socket_addrs() {
                    *resolved.lock().expect("hosts lock") =
                        addresses.map(|address| address.ip()).collect();
                }
            });
        }
        Self {
            target,
            resolved_hosts,
        }
    }
}

impl Transport for SshTransport {
    fn open(&self, command: &str, stage: Stage, batch: bool) -> Result<RemoteProcess> {
        let mut options = vec![
            "-T",
            "-o",
            "ServerAliveInterval=3",
            "-o",
            "ServerAliveCountMax=3",
            "-o",
            if stage == Stage::Bootstrap {
                FIRST_CONNECT_TIMEOUT
            } else {
                "ConnectTimeout=10"
            },
        ];
        if batch {
            options.extend(["-o", "BatchMode=yes"]);
        }
        let mut child = self
            .target
            .command(&options, command)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(if batch {
                Stdio::null()
            } else if stage == Stage::Bootstrap {
                Stdio::piped()
            } else {
                Stdio::inherit()
            })
            .spawn()
            .with_context(|| format!("could not run {}", self.target.program))?;
        let stdout = child.stdout.take().expect("stdout is piped");
        let stdin = child.stdin.take().expect("stdin is piped");
        let stderr = child.stderr.take();
        Ok(RemoteProcess {
            stdin: Box::new(stdin),
            stdout: Box::new(stdout),
            stderr: stderr.map(|stderr| Box::new(stderr) as Box<dyn io::Read + Send>),
            handle: Box::new(ChildHandle(child)),
        })
    }

    fn prepare_worker(&self, checked: Option<RemoteInfo>) -> Result<(RemoteInfo, String)> {
        let info = match checked {
            Some(info) => info,
            None => remote::probe(&self.target, false)?,
        };
        let worker = remote::ensure_worker(&self.target, &info, false)?;
        Ok((info, worker))
    }

    fn host_addresses(&self) -> Vec<IpAddr> {
        self.resolved_hosts.lock().expect("hosts lock").clone()
    }

    fn sync_clipboard(&self, command: &str, local: &Path) -> Result<()> {
        clipboard::sync_to_host(&self.target, command, local)
    }

    fn fetch_outbox(&self, command: &str, inbox: &Path, device: &str) -> Result<usize> {
        crate::inbox::fetch_from_host(&self.target, command, inbox, device).map(|saved| saved.len())
    }

    fn note_udp_working(&self) {
        firewall::note_working(&self.target);
    }

    fn note_udp_blocked(&self) -> Option<String> {
        firewall::note_blocked(&self.target);
        Some(firewall::open_udp_command(&self.target))
    }
}

struct ChildHandle(Child);

impl ProcessHandle for ChildHandle {
    fn wait(&mut self) -> Option<i32> {
        self.0.wait().ok().and_then(|status| status.code())
    }

    fn kill(&mut self) {
        let _ = self.0.kill();
    }
}

/// The terminal `ferry-remote` runs in.
pub struct TerminalFrontend {
    /// The terminal is Ferry (see [`Frontend::shows_link_state`]).
    ferry: bool,
}

impl TerminalFrontend {
    pub fn new() -> Self {
        Self {
            ferry: terminal_shows_link_state(),
        }
    }
}

impl Default for TerminalFrontend {
    fn default() -> Self {
        Self::new()
    }
}

impl Frontend for TerminalFrontend {
    fn size(&self) -> (u16, u16) {
        terminal::size()
    }

    fn take_window_change(&self) -> bool {
        terminal::take_window_change()
    }

    fn report_link_state(&mut self, state: LinkState, session: &str) {
        terminal::report_link_state(state, session);
    }

    fn notice(&mut self, message: &str) {
        terminal::notice(message);
    }

    fn shows_link_state(&self) -> bool {
        self.ferry
    }

    fn adopts_integration(&self) -> bool {
        self.ferry
    }
}

/// Whether the terminal shows the link state itself (see [`terminal::report_link_state`]), as
/// Ferry does in a bar at the top of the pane: then losing and regaining the connection is not
/// written into the session's output. Ferry sets `FERRY_TERMINAL` in the shells it starts.
fn terminal_shows_link_state() -> bool {
    std::env::var_os("FERRY_TERMINAL").is_some_and(|value| !value.is_empty())
}

/// Passes what is typed in the local terminal to the session.
pub fn spawn_stdin_reader(control: SessionControl) {
    thread::spawn(move || {
        let mut stdin = Input::stdin();
        let mut buffer = [0u8; 4096];
        loop {
            match stdin.read(&mut buffer) {
                Ok(0) => {
                    control.input_closed();
                    return;
                }
                Ok(n) => {
                    if !control.input(buffer[..n].to_vec()) {
                        return;
                    }
                }
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(_) => {
                    control.input_closed();
                    return;
                }
            }
        }
    });
}

/// The local terminal's settings that a new session's shell gets.
pub fn locale_env() -> Vec<(String, String)> {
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
