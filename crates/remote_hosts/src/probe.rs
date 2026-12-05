//! Checking a remote host with `ferry-remote --list --json --batch`: whether `ssh` can log
//! in without asking anything, whether the worker is (or can be) there, and which sessions
//! the host has.

use serde::Deserialize;

/// What the worker reported about the host.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct WorkerListing {
    /// `uname -s`, for example `Linux` or `Darwin`, or `Windows`.
    #[serde(default)]
    pub os: String,
    /// `uname -m`; on Windows `AMD64` or `ARM64`.
    #[serde(default)]
    pub arch: String,
    /// The host's login shell, such as `/bin/zsh`; on Windows the shell its SSH server runs
    /// commands with, such as `cmd.exe`.
    #[serde(default)]
    pub login_shell: String,
    /// What `hostname` says on the host.
    #[serde(default)]
    pub hostname: String,
    /// The login name there.
    #[serde(default)]
    pub user: String,
    /// The hash of the host's machine id, which the account's devices report too.
    #[serde(default)]
    pub machine_hash: Option<String>,
    /// A compatible worker installed on the host.
    #[serde(default)]
    pub worker: Option<String>,
    /// Whether the local worker can copy itself there on first attach.
    #[serde(default)]
    pub can_install: bool,
    /// Whether this check just installed the worker there.
    #[serde(default)]
    pub installed_now: bool,
    #[serde(default)]
    pub sessions: Vec<WorkerSession>,
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct WorkerSession {
    pub name: String,
    #[serde(default)]
    pub shell: String,
    /// A program other than the shell is in the foreground.
    #[serde(default)]
    pub busy: bool,
    #[serde(default)]
    pub attached_clients: usize,
    #[serde(default)]
    pub last_output_unix: u64,
    /// The shell has exited; attaching starts it again with the earlier output.
    #[serde(default)]
    pub exited: bool,
    #[serde(default)]
    pub exit_code: Option<i32>,
    /// The shell started with Ferry's integration loaded, so it is taken over as it is when
    /// attached, rather than set up by typing into it.
    #[serde(default)]
    pub integrated: bool,
}

impl WorkerListing {
    /// Whether sessions can be attached on the host.
    pub fn can_connect(&self) -> bool {
        self.worker.is_some() || self.can_install
    }

    /// The shell a session runs: the session's own, or the host's login shell for a new one.
    pub fn shell_of(&self, session: &str) -> &str {
        self.sessions
            .iter()
            .find(|known| known.name == session)
            .map(|known| known.shell.as_str())
            .filter(|shell| !shell.is_empty())
            .unwrap_or(&self.login_shell)
    }

    pub fn session(&self, name: &str) -> Option<&WorkerSession> {
        self.sessions.iter().find(|session| session.name == name)
    }
}

/// Why a host could not be checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeFailure {
    /// The host name does not resolve.
    UnknownHost,
    /// Nothing answers at the address, or the network does not reach it.
    Unreachable,
    /// The connection was refused: usually no SSH server is running there.
    Refused,
    TimedOut,
    /// The host's key is not known yet and has to be confirmed once.
    HostKeyUnknown,
    /// The host's key differs from the one recorded: possibly someone in between.
    HostKeyChanged,
    /// Logging in needs a password or a key that is not available.
    AuthFailed,
    /// Logged in, but the output was not what the check prints, for example because the
    /// account only allows certain commands.
    UnexpectedOutput(String),
    /// Anything else that was reported, with its last message.
    Other(String),
}

/// Interprets how `ferry-remote --list --json` ended.
pub fn parse_outcome(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<WorkerListing, ProbeFailure> {
    if exit_code == Some(0) {
        let json = stdout
            .lines()
            .rfind(|line| line.trim_start().starts_with('{'));
        return json
            .and_then(|json| serde_json::from_str(json).ok())
            .ok_or_else(|| ProbeFailure::UnexpectedOutput(last_line(stdout)));
    }
    Err(classify_ssh_error(stderr))
}

/// Recognises the usual `ssh` errors in its messages.
pub fn classify_ssh_error(stderr: &str) -> ProbeFailure {
    let lower = stderr.to_lowercase();
    if lower.contains("remote host identification has changed") {
        ProbeFailure::HostKeyChanged
    } else if lower.contains("host key verification failed")
        || lower.contains("no ed25519 host key is known")
        || lower.contains("host key is known for")
    {
        ProbeFailure::HostKeyUnknown
    } else if lower.contains("permission denied") || lower.contains("too many authentication") {
        ProbeFailure::AuthFailed
    } else if lower.contains("could not resolve hostname")
        || lower.contains("name or service not known")
        || lower.contains("nodename nor servname")
    {
        ProbeFailure::UnknownHost
    } else if lower.contains("connection refused") {
        ProbeFailure::Refused
    } else if lower.contains("timed out") || lower.contains("timeout") {
        ProbeFailure::TimedOut
    } else if lower.contains("no route to host")
        || lower.contains("network is unreachable")
        || lower.contains("host is down")
    {
        ProbeFailure::Unreachable
    } else {
        ProbeFailure::Other(last_line(stderr))
    }
}

fn last_line(text: &str) -> String {
    text.lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or_default()
        .chars()
        .take(200)
        .collect()
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
