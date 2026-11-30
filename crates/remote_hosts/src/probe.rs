//! Checking a remote host: whether `ssh` can log in without asking anything, whether the host
//! has `mosh-server` and `zellij`, and which zellij sessions it has.

use std::path::Path;

use crate::command::Target;

/// How long `ssh` may take to set up the connection.
pub const CONNECT_TIMEOUT_SECS: u32 = 6;

const BEGIN_MARKER: &str = "FERRY-PROBE-1";
const SESSIONS_MARKER: &str = "FERRY-SESSIONS";
const END_MARKER: &str = "FERRY-END";

/// Runs on the remote host under `sh`. It must not contain single quotes: it is passed as one
/// single-quoted argument. Tools are also looked for where package managers put them, since
/// a non-interactive login often has a short `PATH` (Homebrew on macOS, for example).
const REMOTE_SCRIPT: &str = r#"echo FERRY-PROBE-1
echo "os=$(uname -s 2>/dev/null)"
echo "charmap=$(locale charmap 2>/dev/null)"
z=
for t in mosh-server zellij; do
  p=$(command -v "$t" 2>/dev/null)
  if [ -z "$p" ]; then
    for d in "$HOME/.cargo/bin" "$HOME/.local/bin" /opt/homebrew/bin /usr/local/bin /home/linuxbrew/.linuxbrew/bin "$HOME/.nix-profile/bin" /run/current-system/sw/bin /snap/bin; do
      if [ -x "$d/$t" ]; then p="$d/$t"; break; fi
    done
  fi
  echo "$t=$p"
  if [ "$t" = zellij ]; then z="$p"; fi
done
echo FERRY-SESSIONS
if [ -n "$z" ]; then
  "$z" list-sessions --no-formatting 2>/dev/null || "$z" list-sessions 2>/dev/null
fi
echo FERRY-END"#;

/// What a successful check found on the host.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProbeReport {
    /// `uname -s`, for example `Linux` or `Darwin`.
    pub os: String,
    /// Whether the login's locale is UTF-8, which `mosh-server` requires.
    pub utf8_locale: bool,
    pub mosh_server: Option<String>,
    pub zellij: Option<String>,
    pub sessions: Vec<ZellijSession>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ZellijSession {
    pub name: String,
    /// The session's processes have ended; attaching resurrects it.
    pub exited: bool,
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
    /// Anything else `ssh` reported, with its last message.
    Other(String),
}

impl ProbeReport {
    /// Whether mosh and zellij can be used on the host.
    pub fn can_connect(&self) -> bool {
        self.mosh_server.is_some() && self.zellij.is_some()
    }
}

/// The arguments for `ssh` that check `target`.
pub fn probe_args(config_path: &Path, target: &Target) -> Vec<String> {
    let mut args = vec![
        "-F".to_owned(),
        config_path.display().to_string(),
        "-T".to_owned(),
        "-o".to_owned(),
        "BatchMode=yes".to_owned(),
        "-o".to_owned(),
        format!("ConnectTimeout={CONNECT_TIMEOUT_SECS}"),
        "-o".to_owned(),
        "ServerAliveInterval=5".to_owned(),
        "-o".to_owned(),
        "ServerAliveCountMax=2".to_owned(),
    ];
    args.extend(target.ssh_args());
    args.push(format!("sh -c '{REMOTE_SCRIPT}'"));
    args
}

/// Interprets how `ssh` ended.
pub fn parse_outcome(
    exit_code: Option<i32>,
    stdout: &str,
    stderr: &str,
) -> Result<ProbeReport, ProbeFailure> {
    if let Some(report) = parse_report(stdout) {
        return Ok(report);
    }
    if exit_code == Some(255) || !stderr.trim().is_empty() {
        let failure = classify_ssh_error(stderr);
        if exit_code == Some(255) || !matches!(failure, ProbeFailure::Other(_)) {
            return Err(failure);
        }
    }
    let shown = if stderr.trim().is_empty() {
        stdout
    } else {
        stderr
    };
    Err(ProbeFailure::UnexpectedOutput(last_line(shown)))
}

fn classify_ssh_error(stderr: &str) -> ProbeFailure {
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

/// Reads the check's output. Returns `None` unless it ran to the end.
fn parse_report(stdout: &str) -> Option<ProbeReport> {
    let mut lines = stdout
        .lines()
        .skip_while(|line| line.trim() != BEGIN_MARKER);
    lines.next()?;
    let mut report = ProbeReport::default();
    for line in lines.by_ref() {
        let line = line.trim();
        if line == SESSIONS_MARKER {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let value = value.trim();
        let path = (!value.is_empty()).then(|| value.to_owned());
        match key {
            "os" => report.os = value.to_owned(),
            "charmap" => {
                report.utf8_locale =
                    value.eq_ignore_ascii_case("utf-8") || value.eq_ignore_ascii_case("utf8")
            }
            "mosh-server" => report.mosh_server = path,
            "zellij" => report.zellij = path,
            _ => {}
        }
    }
    let mut finished = false;
    for line in lines {
        let line = strip_ansi(line);
        let line = line.trim();
        if line == END_MARKER {
            finished = true;
            break;
        }
        if let Some(session) = parse_session_line(line) {
            if !report
                .sessions
                .iter()
                .any(|known| known.name == session.name)
            {
                report.sessions.push(session);
            }
        }
    }
    finished.then_some(report)
}

/// Reads one line of `zellij list-sessions`, such as
/// `main [Created 2h 3m ago] (EXITED - attach to resurrect)`.
fn parse_session_line(line: &str) -> Option<ZellijSession> {
    if line.is_empty() || line.starts_with("No active zellij sessions") {
        return None;
    }
    let name = match line.find(" [Created") {
        Some(end) => &line[..end],
        None => line.split_whitespace().next()?,
    };
    let name = name.trim();
    if name.is_empty() {
        return None;
    }
    Some(ZellijSession {
        name: name.to_owned(),
        exited: line.contains("EXITED"),
    })
}

/// Removes terminal color sequences, which older zellij versions always print.
fn strip_ansi(text: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' {
            if chars.peek() == Some(&'[') {
                chars.next();
                for c in chars.by_ref() {
                    if c.is_ascii_alphabetic() {
                        break;
                    }
                }
            }
        } else {
            result.push(c);
        }
    }
    result
}

#[cfg(test)]
#[path = "probe_tests.rs"]
mod tests;
