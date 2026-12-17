//! The core of Ferry's iOS app, for Swift (through UniFFI): connecting to a host over SSH
//! with this device's key, listing and ending its ferry-remote sessions, and attaching to one
//! with [`ferry_remote::client::Session`], which keeps it attached over UDP across network
//! changes and the app being suspended.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

use ferry_remote::client::{Frontend, Outcome, Session, SessionControl, SessionOptions};
use ferry_remote::clipboard;
use ferry_remote::remote::{self, RemoteInfo};
use ferry_remote::terminal::LinkState;
use russh::keys::ssh_key::private::Ed25519Keypair;
use russh::keys::ssh_key::LineEnding;
use russh::keys::PrivateKey;

pub mod share;
mod ssh;

use share::sharer::{SessionShare, ShareFeed, ShareListener};
use share::{AccountLink, ShareAccount};
use ssh::{RusshTransport, SshConfig, SshLink, AUTH_FAILED, HOST_KEY_CHANGED, PASSWORD_REJECTED};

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
    /// The host refused the password given to install this device's key.
    #[error("{message}")]
    PasswordRejected { message: String },
    #[error("{message}")]
    Failed { message: String },
}

impl FerryError {
    fn from_message(message: String) -> Self {
        if message.contains(PASSWORD_REJECTED) {
            Self::PasswordRejected { message }
        } else if message.contains(AUTH_FAILED) {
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

impl From<uniffi::UnexpectedUniFFICallbackError> for FerryError {
    fn from(error: uniffi::UnexpectedUniFFICallbackError) -> Self {
        Self::Failed {
            message: error.reason,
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

/// A row of Ferry's quick commands: typing `name` on `host` runs `command` instead. `host` is
/// `Host` (the computer the file is on), an SSH name, or `*` for every other host.
#[derive(uniffi::Record, serde::Deserialize, serde::Serialize, Clone)]
pub struct QuickCommandRow {
    pub name: String,
    pub host: String,
    pub command: String,
}

#[derive(serde::Deserialize, serde::Serialize, Default)]
struct QuickCommandsFile {
    #[serde(default, rename = "quick_command")]
    rows: Vec<QuickCommandRow>,
}

/// Reads quick commands in the format of Ferry's `quick_commands.toml`.
#[uniffi::export]
pub fn parse_quick_commands(text: String) -> Result<Vec<QuickCommandRow>, FerryError> {
    toml::from_str::<QuickCommandsFile>(&text)
        .map(|file| file.rows)
        .map_err(|error| FerryError::Failed {
            message: format!("the quick commands file cannot be read: {error}"),
        })
}

/// What syncing the quick commands with the account leaves.
#[derive(uniffi::Record)]
pub struct SyncedQuickCommands {
    /// The phone's rows, with the account's changes (its own order, new rows after).
    pub rows: Vec<QuickCommandRow>,
    /// The account's rows now, to keep for the next sync.
    pub account: Vec<QuickCommandRow>,
}

/// Syncs the phone's quick commands (`local`) with the account's, given the account's rows at
/// the last sync (`base`, empty before the first one): a three-way merge shared with the
/// desktop (see `session_relay::quick_commands`). Blocks; call it off the main thread.
#[uniffi::export]
pub fn sync_quick_commands(
    account: ShareAccount,
    link: Arc<dyn AccountLink>,
    base: Vec<QuickCommandRow>,
    local: Vec<QuickCommandRow>,
) -> Result<SyncedQuickCommands, FerryError> {
    use session_relay::quick_commands::{sync, CommandRow};
    let to_row = |row: QuickCommandRow| CommandRow {
        name: row.name,
        host: row.host,
        command: row.command,
    };
    let from_row = |row: CommandRow| QuickCommandRow {
        name: row.name,
        host: row.host,
        command: row.command,
    };
    let backend = share::backend(&account, link);
    let base: Vec<_> = base.into_iter().map(to_row).collect();
    let local: Vec<_> = local.into_iter().map(to_row).collect();
    let synced = runtime().block_on(sync(&backend, &base, &local))?;
    Ok(SyncedQuickCommands {
        rows: synced.rows.into_iter().map(from_row).collect(),
        account: synced.account.into_iter().map(from_row).collect(),
    })
}

#[derive(uniffi::Record)]
pub struct HostConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    /// This device's private key, in OpenSSH format.
    pub private_key: String,
    /// SHA256 fingerprints the host's key must have one of, once known (from pairing, or
    /// [`FerryHost::host_key`] on first use). Empty accepts any key.
    pub expected_host_keys: Vec<String>,
}

/// The last lines a session showed, for a glance without opening it.
#[derive(uniffi::Record)]
pub struct SessionPreview {
    pub name: String,
    pub lines: Vec<String>,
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
    private_key: PrivateKey,
    /// What the last check found.
    info: Mutex<Option<RemoteInfo>>,
}

#[uniffi::export]
impl FerryHost {
    #[uniffi::constructor]
    pub fn new(config: HostConfig) -> Result<Arc<Self>, FerryError> {
        let parsed = parse_key(&config.private_key)?;
        let private_key = Arc::new(parsed.clone());
        Ok(Arc::new(Self {
            private_key: parsed,
            link: SshLink::new(SshConfig {
                host: config.host,
                port: config.port,
                user: config.user,
                private_key,
                expected_host_keys: config.expected_host_keys,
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

    /// Copies a file (a photo, a screenshot, a document) into the host's clipboard folder,
    /// where programs there such as an AI agent can read it, and returns its path on the host.
    /// Blocks; call it off the main thread.
    ///
    /// The files go to `~/.ferry-remote/clipboard/iphone/`: Ferry on a computer mirrors its
    /// own clipboard to the folder itself and removes other files there, not subfolders. The
    /// subfolder keeps to the clipboard's size limit, dropping the oldest files.
    pub fn upload_clipboard(&self, name: String, data: Vec<u8>) -> Result<String, FerryError> {
        if !clipboard::is_valid_name(&name) {
            return Err(FerryError::Failed {
                message: format!("{name:?} cannot name a file"),
            });
        }
        if data.is_empty() || data.len() as u64 > clipboard::MAX_FILE_BYTES {
            return Err(FerryError::Failed {
                message: format!(
                    "files up to {} MB can be sent",
                    clipboard::MAX_FILE_BYTES >> 20
                ),
            });
        }
        let cached = self.info.lock().expect("info lock").clone();
        let info = match cached {
            Some(info) => info,
            None => remote::probe_with(|command| self.link.run_blocking(command))
                .map_err(|error| self.error(error))?,
        };
        if info.is_windows() {
            return Err(FerryError::Failed {
                message: "sending files to Windows hosts is not supported yet".to_owned(),
            });
        }
        let script = format!(
            r#"set -e
umask 077
d="$HOME/.ferry-remote/clipboard/iphone"
mkdir -p "$d"
t="$d/.upload.$$"
cat > "$t"
mv -f "$t" "$d/"{name}
# Names may hold spaces (files saved by older versions): one per line, not split on words.
ls -t "$d" | {{
  total=0
  while IFS= read -r f; do
    s=$(wc -c < "$d/$f" 2>/dev/null) || s=0
    total=$((total + s))
    if [ "$total" -gt {limit} ]; then rm -f "$d/$f"; fi
  done
}}
printf "%s
" "$d/"{name}"#,
            name = remote::quote(&name),
            limit = clipboard::MAX_TOTAL_BYTES,
        );
        let command = format!("sh -c {}", remote::quote(&script));
        let output = self
            .link
            .run_with_input_blocking(&command, data)
            .map_err(|error| self.error(error))?;
        let path = String::from_utf8_lossy(&output.stdout).trim().to_owned();
        if output.code != Some(0) || path.is_empty() {
            return Err(FerryError::Failed {
                message: format!(
                    "could not save the file on the host: {}",
                    String::from_utf8_lossy(&output.stderr).trim()
                ),
            });
        }
        Ok(path)
    }

    /// The quick commands defined by Ferry on this host (`~/.ferry/quick_commands.toml`),
    /// none when it has no such file. Blocks; call it off the main thread.
    pub fn quick_commands(&self) -> Result<Vec<QuickCommandRow>, FerryError> {
        let output = self
            .link
            .run_blocking("cat ~/.ferry/quick_commands.toml 2>/dev/null")
            .map_err(|error| self.error(error))?;
        let text = String::from_utf8_lossy(&output.stdout);
        if text.trim().is_empty() {
            return Ok(Vec::new());
        }
        parse_quick_commands(text.into_owned())
    }

    /// Logs in once with the user's password and adds this device's key to their
    /// `authorized_keys`, for hosts without Ferry to pair through. The password is not kept.
    /// Blocks; call it off the main thread.
    pub fn install_key_with_password(&self, password: String) -> Result<(), FerryError> {
        let public_key = key_pair(&self.private_key)?.public_openssh;
        runtime()
            .block_on(self.link.install_key_with_password(&password, &public_key))
            .map_err(|error| self.error(error))
    }

    /// The last `line_count` lines each named session showed. Blocks; call it off the main
    /// thread.
    pub fn session_previews(
        &self,
        names: Vec<String>,
        line_count: u32,
    ) -> Result<Vec<SessionPreview>, FerryError> {
        const MARK: &str = "FERRY-PREVIEW";
        let cached = self.info.lock().expect("info lock").clone();
        let info = match cached {
            Some(info) => info,
            None => remote::probe_with(|command| self.link.run_blocking(command))
                .map_err(|error| self.error(error))?,
        };
        let Some(worker) = info.worker.clone() else {
            return Ok(Vec::new());
        };
        if info.is_windows() || names.is_empty() {
            return Ok(Vec::new());
        }
        let mut script = String::new();
        for name in &names {
            script.push_str(&format!(
                "echo {MARK} {quoted_name}; {} 2>/dev/null; echo; ",
                info.worker_command(
                    &worker,
                    &["history", "--session", name, "--max-bytes", "6000"]
                ),
                quoted_name = remote::quote(name),
            ));
        }
        let output = self
            .link
            .run_blocking(&format!("sh -c {}", remote::quote(&script)))
            .map_err(|error| self.error(error))?;
        let mut previews = Vec::new();
        let marker = format!("{MARK} ");
        let text = output.stdout;
        let mut start = 0;
        let mut parts: Vec<(String, &[u8])> = Vec::new();
        let mut current: Option<String> = None;
        let mut index = 0;
        while index < text.len() {
            let line_end = text[index..]
                .iter()
                .position(|&byte| byte == b'\n')
                .map_or(text.len(), |at| index + at + 1);
            let line = &text[index..line_end];
            if line.starts_with(marker.as_bytes()) {
                if let Some(name) = current.take() {
                    parts.push((name, &text[start..index]));
                }
                current = Some(
                    String::from_utf8_lossy(&line[marker.len()..])
                        .trim()
                        .to_owned(),
                );
                start = line_end;
            }
            index = line_end;
        }
        if let Some(name) = current {
            parts.push((name, &text[start..]));
        }
        for (name, bytes) in parts {
            let rendered = ferry_remote::screen::Screen::render_text(bytes, 120, 60);
            let mut lines: Vec<String> = rendered
                .lines()
                .map(|line| line.trim_end().to_owned())
                .filter(|line| !line.trim().is_empty())
                .collect();
            let keep = line_count as usize;
            if lines.len() > keep {
                lines.drain(..lines.len() - keep);
            }
            let lines = lines.iter().map(|line| redact(line)).collect();
            previews.push(SessionPreview { name, lines });
        }
        Ok(previews)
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
        let feed = Arc::new(ShareFeed::default());
        feed.resize(config.cols.max(1), config.rows.max(1));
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
                inbox_dir: None,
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
            Box::new(AppOutput {
                listener: listener.clone(),
                feed: feed.clone(),
            }),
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
        Arc::new(FerrySession {
            control,
            size,
            feed,
        })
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
    /// The session's output for sharing it.
    feed: Arc<ShareFeed>,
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
        self.feed.resize(size.0, size.1);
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

    /// Shares the session as the app's account: viewers see its output and, with edit access,
    /// type into it. Sharing goes on until [`SessionShare::stop`] or the session ends.
    pub fn share(
        &self,
        account: ShareAccount,
        link: Arc<dyn AccountLink>,
        listener: Arc<dyn ShareListener>,
    ) -> Arc<SessionShare> {
        let control = self.control.clone();
        share::sharer::start(
            self.feed.clone(),
            Arc::new(move |bytes| {
                control.input(bytes);
            }),
            account,
            link,
            listener,
        )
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

struct AppOutput {
    listener: Arc<dyn SessionListener>,
    feed: Arc<ShareFeed>,
}

impl Write for AppOutput {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        if !bytes.is_empty() {
            self.feed.output(bytes);
            self.listener.on_output(bytes.to_vec());
        }
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A line with what looks like a secret masked, for previews shown at a glance: API keys and
/// tokens (long runs of letters and digits, or `sk-...`), values of variables named like
/// secrets, and passwords in `user:password@host`.
pub fn redact(line: &str) -> String {
    const MASK: &str = "•••";
    line.split(' ')
        .map(|word| redact_word(word, MASK))
        .collect::<Vec<_>>()
        .join(" ")
}

fn redact_word(word: &str, mask: &str) -> String {
    // `user:password@host`, perhaps after `scheme://` or `NAME=`.
    if let Some(at) = word.rfind('@') {
        let before = &word[..at];
        let start = before.rfind("://").map_or_else(
            || before.rfind('=').map_or(0, |equals| equals + 1),
            |scheme| scheme + 3,
        );
        if let Some(colon) = before[start..].find(':') {
            let colon = start + colon;
            return format!("{}{mask}{}", &word[..=colon], &word[at..]);
        }
    }
    // `NAME=value`: a value of a variable named like a secret, or one that looks like one.
    if let Some(equals) = word.find('=') {
        let (name, value) = (&word[..equals], &word[equals + 1..]);
        if !name.is_empty() && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_') {
            let upper = name.to_ascii_uppercase();
            let named_secret = ["TOKEN", "KEY", "SECRET", "PASSWORD", "PASS"]
                .iter()
                .any(|part| upper.contains(part));
            if named_secret && !value.is_empty() {
                return format!("{name}={mask}");
            }
            return format!("{name}={}", redact_word(value, mask));
        }
    }
    if looks_like_secret(word) {
        return mask.to_owned();
    }
    word.to_owned()
}

fn looks_like_secret(word: &str) -> bool {
    let word = word.trim_matches(|c: char| matches!(c, '"' | '\'' | ',' | ';' | ')' | '('));
    if word.starts_with("sk-") && word.len() >= 20 {
        return true;
    }
    let token_chars = word
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '=' | '_' | '-' | '.'));
    let digits = word.chars().filter(char::is_ascii_digit).count();
    let letters = word.chars().filter(char::is_ascii_alphabetic).count();
    token_chars && word.len() >= 24 && digits >= 3 && letters >= 8
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
