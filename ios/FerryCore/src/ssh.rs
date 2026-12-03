//! SSH to a remote host with russh, as the transport of [`ferry_remote::client`]: each command
//! runs on a channel of one shared connection, which is opened when needed and closed after a
//! while without channels (once a session moved to UDP it is not needed).

use std::io::{self, Read, Write};
use std::net::{IpAddr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc as std_mpsc;
use std::sync::{Arc, Condvar, Mutex as StdMutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context as _, Result};
use ferry_remote::client::{ProcessHandle, RemoteProcess, Stage, Transport};
use ferry_remote::remote::{self, CommandOutput, RemoteInfo};
use russh::client::{self, Handle};
use russh::keys::{HashAlg, PrivateKey, PrivateKeyWithHashAlg, PublicKeyOrCertificate};
use russh::{ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect};
use tokio::sync::{mpsc, Mutex, Notify};

use crate::runtime;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(6);
/// How long a command run to completion (such as the host check) may take.
const RUN_TIMEOUT: Duration = Duration::from_secs(40);
/// The connection is closed after this long without channels.
const IDLE_CLOSE: Duration = Duration::from_secs(20);

/// What ssh prints when the server refuses the key, which `ferry_remote::client` recognizes
/// as an error that trying again does not fix.
pub const AUTH_FAILED: &str = "Permission denied (publickey).";
/// Printed when the host's key is not the one remembered.
pub const HOST_KEY_CHANGED: &str = "REMOTE HOST IDENTIFICATION HAS CHANGED";

#[derive(Clone)]
pub struct SshConfig {
    pub host: String,
    pub port: u16,
    pub user: String,
    pub private_key: Arc<PrivateKey>,
    /// The SHA256 fingerprints the host's key must have one of; any key is accepted (and noted
    /// in [`SshLink::host_key`]) when empty.
    pub expected_host_keys: Vec<String>,
}

/// Said when the host refuses the password.
pub const PASSWORD_REJECTED: &str = "Permission denied (password).";

struct HostKeyCheck {
    expected: Vec<String>,
    seen: Arc<StdMutex<Option<String>>>,
}

impl client::Handler for HostKeyCheck {
    type Error = russh::Error;

    async fn check_server_key(
        &mut self,
        key: &PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        let PublicKeyOrCertificate::PublicKey { key, .. } = key else {
            return Ok(false);
        };
        let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
        let accepted = self.expected.is_empty() || self.expected.contains(&fingerprint);
        *self.seen.lock().expect("host key lock") = Some(fingerprint);
        Ok(accepted)
    }
}

/// A shared SSH connection to one host.
pub struct SshLink {
    config: SshConfig,
    handle: Mutex<Option<Arc<Handle<HostKeyCheck>>>>,
    /// The fingerprint of the key the host presented last.
    host_key: Arc<StdMutex<Option<String>>>,
    /// The address connected to last.
    peer: StdMutex<Option<SocketAddr>>,
    /// Channels open now; the connection closes after a while at zero.
    channels: AtomicUsize,
    /// Why the last attempt to connect or run a command failed, for the user.
    last_error: StdMutex<Option<String>>,
}

impl SshLink {
    pub fn new(config: SshConfig) -> Arc<Self> {
        Arc::new(Self {
            config,
            handle: Mutex::new(None),
            host_key: Arc::new(StdMutex::new(None)),
            peer: StdMutex::new(None),
            channels: AtomicUsize::new(0),
            last_error: StdMutex::new(None),
        })
    }

    pub fn host_key(&self) -> Option<String> {
        self.host_key.lock().expect("host key lock").clone()
    }

    pub fn last_error(&self) -> Option<String> {
        self.last_error.lock().expect("error lock").clone()
    }

    fn note_error(&self, error: &str) {
        *self.last_error.lock().expect("error lock") = Some(error.to_owned());
    }

    /// The connection, opened if there is none.
    async fn connection(&self) -> Result<Arc<Handle<HostKeyCheck>>> {
        let mut handle = self.handle.lock().await;
        if let Some(existing) = handle.as_ref().filter(|handle| !handle.is_closed()) {
            return Ok(existing.clone());
        }
        *handle = None;
        let opened = Arc::new(self.connect().await.inspect_err(|error| {
            self.note_error(&format!("{error:#}"));
        })?);
        *handle = Some(opened.clone());
        Ok(opened)
    }

    async fn connect(&self) -> Result<Handle<HostKeyCheck>> {
        let config = &self.config;
        let mut handle = self.handshake().await?;
        let key = PrivateKeyWithHashAlg::new(config.private_key.clone(), None);
        let auth = handle
            .authenticate_publickey(config.user.clone(), key)
            .await
            .context("SSH authentication failed")?;
        if !auth.success() {
            bail!(
                "{AUTH_FAILED} {}@{} does not accept this device's key",
                config.user,
                config.host
            );
        }
        Ok(handle)
    }

    /// Logs in once with the user's password and adds `public_key` (this device's) to their
    /// `~/.ssh/authorized_keys`, so that the key works from then on. The password is not kept.
    pub async fn install_key_with_password(&self, password: &str, public_key: &str) -> Result<()> {
        let mut handle = self.handshake().await?;
        let auth = handle
            .authenticate_password(self.config.user.clone(), password)
            .await
            .context("SSH authentication failed")?;
        if !auth.success() {
            bail!("{PASSWORD_REJECTED}");
        }
        let line = public_key.trim();
        let body: String = line
            .split_whitespace()
            .take(2)
            .collect::<Vec<_>>()
            .join(" ");
        let script = format!(
            "umask 077; mkdir -p ~/.ssh && touch ~/.ssh/authorized_keys && \\
             (grep -qF {body} ~/.ssh/authorized_keys || printf '%s\\n' {line} >> ~/.ssh/authorized_keys) && \\
             chmod 700 ~/.ssh && chmod 600 ~/.ssh/authorized_keys",
            body = remote::quote(&body),
            line = remote::quote(line),
        );
        let channel = handle.channel_open_session().await?;
        channel
            .exec(true, format!("sh -c {}", remote::quote(&script)))
            .await?;
        let (mut read, write) = channel.split();
        let _ = write.eof().await;
        let mut code = None;
        let mut stderr = Vec::new();
        let collect = async {
            while let Some(message) = read.wait().await {
                match message {
                    ChannelMsg::ExitStatus { exit_status } => code = Some(exit_status),
                    ChannelMsg::ExtendedData { data, ext: 1 } => stderr.extend_from_slice(&data),
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
        };
        let finished = tokio::time::timeout(RUN_TIMEOUT, collect).await.is_ok();
        let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        if !finished || code != Some(0) {
            bail!(
                "could not add this device's key on the host: {}",
                String::from_utf8_lossy(&stderr).trim()
            );
        }
        Ok(())
    }

    /// Reaches the host and checks its key, without logging in.
    async fn handshake(&self) -> Result<Handle<HostKeyCheck>> {
        let config = &self.config;
        let addresses: Vec<SocketAddr> =
            tokio::net::lookup_host((config.host.as_str(), config.port))
                .await
                .with_context(|| format!("Could not resolve hostname {}", config.host))?
                .collect();
        if addresses.is_empty() {
            bail!("Could not resolve hostname {}", config.host);
        }
        let mut last_error = None;
        let mut stream = None;
        for address in addresses {
            match tokio::time::timeout(CONNECT_TIMEOUT, tokio::net::TcpStream::connect(address))
                .await
            {
                Ok(Ok(connected)) => {
                    stream = Some((connected, address));
                    break;
                }
                Ok(Err(error)) => last_error = Some(anyhow!(error)),
                Err(_) => last_error = Some(anyhow!("Connection timed out")),
            }
        }
        let Some((stream, address)) = stream else {
            return Err(last_error
                .unwrap_or_else(|| anyhow!("no address"))
                .context(format!(
                    "Could not connect to {}:{}",
                    config.host, config.port
                )));
        };
        let _ = stream.set_nodelay(true);
        *self.peer.lock().expect("peer lock") = Some(address);

        let ssh_config = Arc::new(client::Config {
            keepalive_interval: Some(Duration::from_secs(3)),
            keepalive_max: 3,
            nodelay: true,
            ..client::Config::default()
        });
        let check = HostKeyCheck {
            expected: config.expected_host_keys.clone(),
            seen: self.host_key.clone(),
        };
        let handle = match tokio::time::timeout(
            CONNECT_TIMEOUT * 2,
            client::connect_stream(ssh_config, stream, check),
        )
        .await
        {
            Ok(Ok(handle)) => handle,
            Ok(Err(error)) => {
                let seen = self.host_key();
                if let Some(seen) = &seen {
                    if !config.expected_host_keys.is_empty()
                        && !config.expected_host_keys.contains(seen)
                    {
                        bail!(
                            "{HOST_KEY_CHANGED}: the host's key is now {seen}, not {}",
                            config.expected_host_keys.join(" or ")
                        );
                    }
                }
                return Err(anyhow!(error).context("SSH handshake failed"));
            }
            Err(_) => bail!("SSH handshake timed out"),
        };
        Ok(handle)
    }

    /// Starts `command` on a new channel.
    async fn exec(
        &self,
        command: &str,
    ) -> Result<(ChannelReadHalf, ChannelWriteHalf<client::Msg>)> {
        let connection = self.connection().await?;
        let channel = connection
            .channel_open_session()
            .await
            .context("could not open an SSH channel")?;
        channel
            .exec(true, command)
            .await
            .context("could not run the command")?;
        Ok(channel.split())
    }

    fn channel_opened(&self) {
        self.channels.fetch_add(1, Ordering::SeqCst);
    }

    fn channel_closed(self: &Arc<Self>) {
        if self.channels.fetch_sub(1, Ordering::SeqCst) != 1 {
            return;
        }
        let link = self.clone();
        runtime().spawn(async move {
            tokio::time::sleep(IDLE_CLOSE).await;
            if link.channels.load(Ordering::SeqCst) == 0 {
                link.disconnect().await;
            }
        });
    }

    pub async fn disconnect(&self) {
        if let Some(handle) = self.handle.lock().await.take() {
            let _ = handle.disconnect(Disconnect::ByApplication, "", "en").await;
        }
    }

    /// Runs `command` with no input and collects what it prints.
    pub async fn run(self: &Arc<Self>, command: &str) -> Result<CommandOutput> {
        self.run_with_input(command, Vec::new()).await
    }

    /// Runs `command` with `input` on its stdin and collects what it prints.
    pub async fn run_with_input(
        self: &Arc<Self>,
        command: &str,
        input: Vec<u8>,
    ) -> Result<CommandOutput> {
        let (mut read, write) = self.exec(command).await?;
        self.channel_opened();
        if !input.is_empty() {
            if let Err(error) = write.data_bytes(input).await {
                self.channel_closed();
                return Err(anyhow!(error).context("could not send the file to the host"));
            }
        }
        let _ = write.eof().await;
        let collect = async {
            let mut output = CommandOutput {
                code: None,
                stdout: Vec::new(),
                stderr: Vec::new(),
            };
            while let Some(message) = read.wait().await {
                match message {
                    ChannelMsg::Data { data } => output.stdout.extend_from_slice(&data),
                    ChannelMsg::ExtendedData { data, ext: 1 } => {
                        output.stderr.extend_from_slice(&data)
                    }
                    ChannelMsg::ExitStatus { exit_status } => {
                        output.code = Some(exit_status as i32)
                    }
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            output
        };
        let result = tokio::time::timeout(RUN_TIMEOUT, collect).await;
        self.channel_closed();
        result.map_err(|_| anyhow!("the command on the host did not finish in time"))
    }

    /// Runs `command` to completion from a thread outside the runtime.
    pub fn run_blocking(self: &Arc<Self>, command: &str) -> Result<CommandOutput> {
        runtime().block_on(self.run(command))
    }

    /// Runs `command` with `input` to completion from a thread outside the runtime.
    pub fn run_with_input_blocking(
        self: &Arc<Self>,
        command: &str,
        input: Vec<u8>,
    ) -> Result<CommandOutput> {
        runtime().block_on(self.run_with_input(command, input))
    }
}

/// [`Transport`] over an [`SshLink`]. It cannot install the worker: a host needs Ferry (or
/// `ferry-remote`) installed, as a desktop Ferry connecting once does.
pub struct RusshTransport {
    pub link: Arc<SshLink>,
}

impl Transport for RusshTransport {
    fn open(&self, command: &str, _stage: Stage, _batch: bool) -> Result<RemoteProcess> {
        let (stdout_tx, stdout_rx) = std_mpsc::channel::<Vec<u8>>();
        let (stderr_tx, stderr_rx) = std_mpsc::channel::<Vec<u8>>();
        let (stdin_tx, mut stdin_rx) = mpsc::unbounded_channel::<Vec<u8>>();
        let kill = Arc::new(Notify::new());
        let exit = Arc::new(ExitState::default());

        let link = self.link.clone();
        let command = command.to_owned();
        let task_kill = kill.clone();
        let task_exit = exit.clone();
        runtime().spawn(async move {
            let started = tokio::select! {
                started = link.exec(&command) => started,
                _ = task_kill.notified() => {
                    task_exit.set(Some(255));
                    return;
                }
            };
            let (mut read, write) = match started {
                Ok(halves) => halves,
                Err(error) => {
                    let message = format!("{error:#}");
                    link.note_error(&message);
                    let _ = stderr_tx.send(format!("{message}\n").into_bytes());
                    task_exit.set(Some(255));
                    return;
                }
            };
            link.channel_opened();
            let mut code = None;
            let mut stdin_open = true;
            loop {
                tokio::select! {
                    message = read.wait() => match message {
                        Some(ChannelMsg::Data { data }) => {
                            let _ = stdout_tx.send(data.to_vec());
                        }
                        Some(ChannelMsg::ExtendedData { data, ext: 1 }) => {
                            let _ = stderr_tx.send(data.to_vec());
                        }
                        Some(ChannelMsg::ExitStatus { exit_status }) => {
                            code = Some(exit_status as i32);
                        }
                        Some(ChannelMsg::Close) | None => break,
                        Some(_) => {}
                    },
                    input = stdin_rx.recv(), if stdin_open => match input {
                        Some(bytes) => {
                            if write.data_bytes(bytes).await.is_err() {
                                break;
                            }
                        }
                        None => {
                            stdin_open = false;
                            let _ = write.eof().await;
                        }
                    },
                    _ = task_kill.notified() => {
                        let _ = write.close().await;
                        break;
                    }
                }
            }
            link.channel_closed();
            // Like ssh, 255 when the connection ended without the command's exit code.
            task_exit.set(Some(code.unwrap_or(255)));
        });

        Ok(RemoteProcess {
            stdin: Box::new(PipeWriter(stdin_tx)),
            stdout: Box::new(PipeReader::new(stdout_rx)),
            stderr: Some(Box::new(PipeReader::new(stderr_rx))),
            handle: Box::new(ChannelHandle { kill, exit }),
        })
    }

    fn prepare_worker(&self, checked: Option<RemoteInfo>) -> Result<(RemoteInfo, String)> {
        let info = match checked {
            Some(info) => info,
            None => remote::probe_with(|command| self.link.run_blocking(command))?,
        };
        let worker = info
            .worker
            .clone()
            .ok_or_else(|| anyhow!("{}: {} {}", crate::WORKER_MISSING, info.os, info.arch))?;
        Ok((info, worker))
    }

    fn host_addresses(&self) -> Vec<IpAddr> {
        self.link
            .peer
            .lock()
            .expect("peer lock")
            .map(|address| address.ip())
            .into_iter()
            .collect()
    }
}

#[derive(Default)]
struct ExitState {
    code: StdMutex<Option<Option<i32>>>,
    done: Condvar,
}

impl ExitState {
    fn set(&self, code: Option<i32>) {
        *self.code.lock().expect("exit lock") = Some(code);
        self.done.notify_all();
    }
}

struct ChannelHandle {
    kill: Arc<Notify>,
    exit: Arc<ExitState>,
}

impl ProcessHandle for ChannelHandle {
    fn wait(&mut self) -> Option<i32> {
        let mut code = self.exit.code.lock().expect("exit lock");
        loop {
            if let Some(code) = *code {
                return code;
            }
            code = self.exit.done.wait(code).expect("exit lock");
        }
    }

    fn kill(&mut self) {
        self.kill.notify_one();
    }
}

struct PipeReader {
    receiver: std_mpsc::Receiver<Vec<u8>>,
    buffer: Vec<u8>,
    position: usize,
}

impl PipeReader {
    fn new(receiver: std_mpsc::Receiver<Vec<u8>>) -> Self {
        Self {
            receiver,
            buffer: Vec::new(),
            position: 0,
        }
    }
}

impl Read for PipeReader {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        while self.position >= self.buffer.len() {
            match self.receiver.recv() {
                Ok(chunk) => {
                    self.buffer = chunk;
                    self.position = 0;
                }
                Err(_) => return Ok(0),
            }
        }
        let n = out.len().min(self.buffer.len() - self.position);
        out[..n].copy_from_slice(&self.buffer[self.position..self.position + n]);
        self.position += n;
        Ok(n)
    }
}

struct PipeWriter(mpsc::UnboundedSender<Vec<u8>>);

impl Write for PipeWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0
            .send(bytes.to_vec())
            .map_err(|_| io::Error::from(io::ErrorKind::BrokenPipe))?;
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
