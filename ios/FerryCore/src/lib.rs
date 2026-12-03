//! The core of Ferry's iOS app, for Swift (through UniFFI): connecting to a host over SSH
//! with this device's key, listing and ending its ferry-remote sessions, and attaching to one
//! with [`ferry_remote::client::Session`], which keeps it attached over UDP across network
//! changes and the app being suspended.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use ferry_remote::client::{Frontend, Outcome, Session, SessionControl, SessionOptions};
use ferry_remote::remote::{self, RemoteInfo};
use ferry_remote::terminal::LinkState;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::LineEnding;
use russh::keys::PrivateKey;

mod ssh;

use ssh::{RusshTransport, SshConfig, SshLink, AUTH_FAILED, HOST_KEY_CHANGED};

uniffi::setup_scaffolding!();

/// Marks the error of a host without a compatible worker.
pub(crate) const WORKER_MISSING: &str = "ferry-remote is not installed on this host";

fn runtime() -> &'static tokio::runtime::Runtime {
    static RUNTIME: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    RUNTIME.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .thread_name("ferry-ssh")
            .enable_all()
            .build()
            .expect("tokio runtime")
    })
}

#[derive(Debug, thiserror::Error, uniffi::Error)]
pub enum FerryError {
    /// The host does not accept this device's key.
    #[error("{message}")]
    AuthFailed { message: String },
    /// The host's key is not the one remembered for it.
    #[error("{message}")]
    HostKeyChanged { message: String },
    /// The host has no compatible ferry-remote; a desktop Ferry connecting once installs it.
    #[error("{message}")]
    WorkerMissing { message: String },
    #[error("{message}")]
    Failed { message: String },
}

impl FerryError {
    fn from_message(message: String) -> Self {
        if message.contains(AUTH_FAILED) {
            Self::AuthFailed { message }
        } else if message.contains(HOST_KEY_CHANGED) {
            Self::HostKeyChanged { message }
        } else if message.contains(WORKER_MISSING) {
            Self::WorkerMissing { message }
        } else {
            Self::Failed { message }
        }
    }
}

impl From<anyhow::Error> for FerryError {
    fn from(error: anyhow::Error) -> Self {
        Self::from_message(format!("{error:#}"))
    }
}

/// A key pair for this device, in OpenSSH formats.
#[derive(uniffi::Record)]
pub struct KeyPair {
    pub private_openssh: String,
    /// The line for `authorized_keys`.
    pub public_openssh: String,
}

/// Makes a new Ed25519 key pair.
#[uniffi::export]
pub fn generate_key(comment: String) -> Result<KeyPair, FerryError> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed).map_err(|error| FerryError::Failed {
        message: format!("no randomness: {error}"),
    })?;
    let mut key = PrivateKey::from(Ed25519Keypair::from_seed(&seed));
    key.set_comment(comment);
    key_pair(&key)
}

/// The public key line of an OpenSSH private key.
#[uniffi::export]
pub fn public_key_of(private_openssh: String) -> Result<String, FerryError> {
    Ok(key_pair(&parse_key(&private_openssh)?)?.public_openssh)
}

fn key_pair(key: &PrivateKey) -> Result<KeyPair, FerryError> {
    let failed = |error: russh::keys::ssh_key::Error| FerryError::Failed {
        message: error.to_string(),
    };
    Ok(KeyPair {
        private_openssh: key.to_openssh(LineEnding::LF).map_err(failed)?.to_string(),
        public_openssh: key.public_key().to_openssh().map_err(failed)?,
    })
}

fn parse_key(private_openssh: &str) -> Result<PrivateKey, FerryError> {
    PrivateKey::from_openssh(private_openssh).map_err(|error| FerryError::Failed {
        message: format!("this device's key cannot be read: {error}"),
    })
}

/// Whether `name` can name a session: letters, digits, `.`, `_` and `-`, at most 64.
#[uniffi::export]
pub fn is_valid_session_name(name: String) -> bool {
    !name.is_empty()
        && name.chars().count() <= 64
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
}

#[derive(uniffi::Record)]
pub struct HostConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// This device's private key, in OpenSSH format.
    pub private_key: String,
    /// The SHA256 fingerprint the host's key must have, once known (see
    /// [`FerryHost::host_key`]).
    pub expected_host_key: Option<String>,
}

#[derive(uniffi::Record)]
pub struct SessionSummary {
    pub name: String,
    pub shell: String,
    pub created_unix: u64,
    pub last_output_unix: u64,
    pub attached_clients: u32,
    /// A program runs in the shell.
    pub busy: bool,
    /// The shell exited; attaching starts it again after its earlier output.
    pub exited: bool,
    pub exit_code: Option<i32>,
}

#[derive(uniffi::Record)]
pub struct HostStatus {
    pub os: String,
    pub arch: String,
    pub hostname: String,
    /// The compatible ferry-remote found there, if any.
    pub worker: Option<String>,
    pub worker_version: Option<String>,
    pub sessions: Vec<SessionSummary>,
}

impl From<&RemoteInfo> for HostStatus {
    fn from(info: &RemoteInfo) -> Self {
        Self {
            os: info.os.clone(),
            arch: info.arch.clone(),
            hostname: info.hostname.clone(),
            worker: info.worker.clone(),
            worker_version: info.worker_version.clone(),
            sessions: info
                .sessions
                .iter()
                .map(|session| SessionSummary {
                    name: session.name.clone(),
                    shell: session.shell.clone(),
                    created_unix: session.created_unix,
                    last_output_unix: session.last_output_unix,
                    attached_clients: session.attached_clients as u32,
                    busy: session.busy,
                    exited: session.exited,
                    exit_code: session.exit_code,
                })
                .collect(),
        }
    }
}

#[derive(uniffi::Record)]
pub struct AttachConfig {
    pub session: String,
    pub cols: u16,
    pub rows: u16,
    /// How many bytes of earlier output to show when attaching.
    pub history_bytes: u64,
    /// `LANG` for a newly started session, such as `zh_CN.UTF-8`.
    pub lang: Option<String>,
    /// Move to UDP when the host offers it.
    pub udp: bool,
}

/// How an attached session ended for this device.
#[derive(uniffi::Enum)]
pub enum SessionEnd {
    Exited { code: i32 },
    Detached,
    Failed { error: FerryError },
}

/// What an attached session tells the app. Called from a background thread.
#[uniffi::export(with_foreign)]
pub trait SessionListener: Send + Sync {
    /// Bytes for the terminal.
    fn on_output(&self, data: Vec<u8>);
    fn on_attached(&self);
    /// Whether the host answers.
    fn on_link(&self, up: bool);
    /// A status message for the user.
    fn on_notice(&self, message: String);
    fn on_ended(&self, end: SessionEnd);
}

/// A remote host reached over SSH with this device's key.
#[derive(uniffi::Object)]
pub struct FerryHost {
    link: Arc<SshLink>,
    /// What the last check found.
    info: Mutex<Option<RemoteInfo>>,
}

#[uniffi::export]
impl FerryHost {
    #[uniffi::constructor]
    pub fn new(config: HostConfig) -> Result<Arc<Self>, FerryError> {
        let private_key = Arc::new(parse_key(&config.private_key)?);
        Ok(Arc::new(Self {
            link: SshLink::new(SshConfig {
                host: config.host,
                port: config.port,
                user: config.user,
                private_key,
                expected_host_key: config.expected_host_key,
            }),
            info: Mutex::new(None),
        }))
    }

    /// Checks the host and lists its sessions. Blocks; call it off the main thread.
    pub fn check(&self) -> Result<HostStatus, FerryError> {
        let info = remote::probe_with(|command| self.link.run_blocking(command))
            .map_err(|error| self.error(error))?;
        let status = HostStatus::from(&info);
        *self.info.lock().expect("info lock") = Some(info);
        Ok(status)
    }

    /// Ends a session. Blocks; call it off the main thread.
    pub fn kill_session(&self, name: String) -> Result<(), FerryError> {
        let cached = self.info.lock().expect("info lock").clone();
        let info = match cached {
            Some(info) => info,
            None => remote::probe_with(|command| self.link.run_blocking(command))
                .map_err(|error| self.error(error))?,
        };
        let worker = info
            .worker
            .clone()
            .ok_or_else(|| FerryError::WorkerMissing {
                message: WORKER_MISSING.to_owned(),
            })?;
        let output = self
            .link
            .run_blocking(&info.worker_command(&worker, &["kill", &name]))
            .map_err(|error| self.error(error))?;
        if output.code != Some(0) {
            return Err(FerryError::Failed {
                message: String::from_utf8_lossy(&output.stderr).trim().to_owned(),
            });
        }
        Ok(())
    }

    /// The SHA256 fingerprint of the key the host presented last, to remember for it.
    pub fn host_key(&self) -> Option<String> {
        self.link.host_key()
    }

    /// Closes the SSH connection (sessions on UDP stay attached).
    pub fn disconnect(&self) {
        let link = self.link.clone();
        runtime().spawn(async move { link.disconnect().await });
    }

    /// Attaches to a session, creating it if needed, and keeps it attached until it ends or
    /// [`FerrySession::detach`]. Returns at once; `listener` hears what happens.
    pub fn attach(
        &self,
        config: AttachConfig,
        listener: Arc<dyn SessionListener>,
    ) -> Arc<FerrySession> {
        let size = Arc::new(SizeState {
            size: Mutex::new((config.cols.max(1), config.rows.max(1))),
            changed: AtomicBool::new(false),
        });
        let mut env = vec![
            ("TERM".to_owned(), "xterm-256color".to_owned()),
            ("COLORTERM".to_owned(), "truecolor".to_owned()),
        ];
        if let Some(lang) = config.lang.filter(|lang| !lang.is_empty()) {
            env.push(("LANG".to_owned(), lang));
        }
        let session = Session::new(
            SessionOptions {
                session: config.session,
                history_bytes: config.history_bytes,
                cwd: None,
                start_command: None,
                udp: config.udp,
                clipboard_dir: None,
                escape_key: false,
                env,
            },
            Arc::new(RusshTransport {
                link: self.link.clone(),
            }),
            Box::new(AppFrontend {
                size: size.clone(),
                listener: listener.clone(),
            }),
            Box::new(AppOutput(listener.clone())),
        );
        let control = session.control();
        let link = self.link.clone();
        thread::Builder::new()
            .name("ferry-session".to_owned())
            .spawn(move || {
                let end = run_session(session, &listener, &link);
                listener.on_ended(end);
            })
            .expect("session thread");
        Arc::new(FerrySession { control, size })
    }
}

impl FerryHost {
    /// An error, with what the SSH connection said when that explains it better.
    fn error(&self, error: anyhow::Error) -> FerryError {
        explain(error, &self.link)
    }
}

fn explain(error: anyhow::Error, link: &SshLink) -> FerryError {
    let mut message = format!("{error:#}");
    if let Some(detail) = link.last_error() {
        if !message.contains(&detail) {
            message = format!("{message}: {detail}");
        }
    }
    FerryError::from_message(message)
}

fn run_session(
    mut session: Session,
    listener: &Arc<dyn SessionListener>,
    link: &SshLink,
) -> SessionEnd {
    if let Err(error) = session.connect() {
        return SessionEnd::Failed {
            error: explain(error, link),
        };
    }
    listener.on_attached();
    match session.run() {
        Ok(Outcome::Exited(code)) => SessionEnd::Exited { code },
        Ok(Outcome::Detached) => SessionEnd::Detached,
        Err(error) => SessionEnd::Failed {
            error: explain(error, link),
        },
    }
}

/// An attached session (see [`FerryHost::attach`]).
#[derive(uniffi::Object)]
pub struct FerrySession {
    control: SessionControl,
    size: Arc<SizeState>,
}

#[uniffi::export]
impl FerrySession {
    /// Typed or pasted input.
    pub fn send_input(&self, data: Vec<u8>) {
        self.control.input(data);
    }

    /// The terminal view's size changed.
    pub fn resize(&self, cols: u16, rows: u16) {
        let size = (cols.max(1), rows.max(1));
        let mut current = self.size.size.lock().expect("size lock");
        if *current != size {
            *current = size;
            self.size.changed.store(true, Ordering::SeqCst);
        }
    }

    /// The user turned to this device (the app came to the front, the session was opened):
    /// the session takes this device's size.
    pub fn focus(&self) {
        self.control.focus();
    }

    /// Leaves the session running on the host.
    pub fn detach(&self) {
        self.control.detach();
    }
}

struct SizeState {
    size: Mutex<(u16, u16)>,
    changed: AtomicBool,
}

struct AppFrontend {
    size: Arc<SizeState>,
    listener: Arc<dyn SessionListener>,
}

impl Frontend for AppFrontend {
    fn size(&self) -> (u16, u16) {
        *self.size.size.lock().expect("size lock")
    }

    fn take_window_change(&self) -> bool {
        self.size.changed.swap(false, Ordering::SeqCst)
    }

    fn report_link_state(&mut self, state: LinkState, _session: &str) {
        match state {
            LinkState::Up => self.listener.on_link(true),
            LinkState::Down => self.listener.on_link(false),
            LinkState::Off => {}
        }
    }

    fn notice(&mut self, message: &str) {
        self.listener.on_notice(message.to_owned());
    }

    fn shows_link_state(&self) -> bool {
        true
    }

    fn adopts_integration(&self) -> bool {
        false
    }
}

struct AppOutput(Arc<dyn SessionListener>);

impl Write for AppOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !bytes.is_empty() {
            self.0.on_output(bytes.to_vec());
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
