//! Reaching the remote host over SSH: finding a compatible `ferry-ssh-worker` there,
//! installing this one when there is none, and running its proxy.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Stdio};

use anyhow::{bail, Context as _, Result};
use serde::Serialize;

use crate::protocol::{SessionInfo, PROTOCOL_VERSION};
use crate::terminal::text;

/// Where the worker installs itself on remote hosts, relative to the home directory.
pub const INSTALL_DIR: &str = ".ferry-ssh-worker/bin";

const BEGIN: &str = "FSW-PROBE";
const SESSIONS: &str = "FSW-SESSIONS";
const END: &str = "FSW-END";

/// How to run `ssh` to the remote host.
#[derive(Clone, Debug, Default)]
pub struct SshTarget {
    pub program: String,
    /// Options for `ssh` given on the command line, such as `-p 2222` or `-F file`.
    pub options: Vec<String>,
    pub destination: String,
}

/// What a check of the remote host found.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct RemoteInfo {
    /// `uname -s`, such as `Linux` or `Darwin`.
    pub os: String,
    /// `uname -m`, such as `x86_64` or `arm64`.
    pub arch: String,
    pub home: String,
    pub login_shell: String,
    /// A compatible `ferry-ssh-worker` on the host.
    pub worker: Option<String>,
    /// Whether this program can be copied there because the host's platform matches.
    pub can_install: bool,
    /// The host's sessions, when a compatible worker was found.
    pub sessions: Vec<SessionInfo>,
}

impl SshTarget {
    /// An `ssh` command for this target that runs `remote_command`.
    pub fn command(&self, extra_options: &[&str], remote_command: &str) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(&self.options)
            .args(extra_options)
            .arg(&self.destination)
            .arg("--")
            .arg(remote_command);
        command
    }
}

/// The check run on the remote host under `sh`. It must not contain single quotes.
fn probe_script() -> String {
    format!(
        r#"echo {BEGIN}
echo "os=$(uname -s)"
echo "arch=$(uname -m)"
echo "home=$HOME"
echo "shell=$SHELL"
found=
for c in "$HOME/{INSTALL_DIR}/ferry-ssh-worker" "$(command -v ferry-ssh-worker 2>/dev/null)" /opt/ferry/ferry-ssh-worker /Applications/Ferry.app/Contents/MacOS/ferry-ssh-worker "$HOME/Applications/Ferry.app/Contents/MacOS/ferry-ssh-worker"; do
  if [ -n "$c" ] && [ -x "$c" ]; then
    v=$("$c" protocol-version 2>/dev/null)
    echo "candidate=$v|$c"
    case "$v" in "{PROTOCOL_VERSION} "*) if [ -z "$found" ]; then found="$c"; fi ;; esac
  fi
done
echo {SESSIONS}
if [ -n "$found" ]; then "$found" list 2>/dev/null; fi
echo
echo {END}"#
    )
}

fn single_quoted(script: &str) -> String {
    debug_assert!(!script.contains('\''));
    format!("sh -c '{script}'")
}

/// Checks the remote host. `batch` makes `ssh` fail instead of asking for anything.
pub fn probe(target: &SshTarget, batch: bool) -> Result<RemoteInfo> {
    let mut options = vec!["-T"];
    if batch {
        options.extend(["-o", "BatchMode=yes"]);
    }
    let output = target
        .command(&options, &single_quoted(&probe_script()))
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .output()
        .with_context(|| format!("could not run {}", target.program))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    match parse_probe(&stdout) {
        Some(info) => Ok(info),
        None => {
            let stderr = String::from_utf8_lossy(&output.stderr);
            let detail = stderr
                .lines()
                .rfind(|line| !line.trim().is_empty())
                .unwrap_or("ssh ended without output");
            bail!("{detail}")
        }
    }
}

pub(crate) fn parse_probe(stdout: &str) -> Option<RemoteInfo> {
    let mut lines = stdout.lines().skip_while(|line| line.trim() != BEGIN);
    lines.next()?;
    let mut info = RemoteInfo::default();
    for line in lines.by_ref() {
        let line = line.trim();
        if line == SESSIONS {
            break;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        match key {
            "os" => info.os = value.to_owned(),
            "arch" => info.arch = value.to_owned(),
            "home" => info.home = value.to_owned(),
            "shell" => info.login_shell = value.to_owned(),
            "candidate" => {
                let Some((version, path)) = value.split_once('|') else {
                    continue;
                };
                let protocol = version.split_whitespace().next();
                if info.worker.is_none() && protocol == Some(&PROTOCOL_VERSION.to_string()) {
                    info.worker = Some(path.to_owned());
                }
            }
            _ => {}
        }
    }
    let mut sessions_json = String::new();
    let mut finished = false;
    for line in lines {
        if line.trim() == END {
            finished = true;
            break;
        }
        sessions_json.push_str(line);
    }
    if !finished {
        return None;
    }
    if !sessions_json.trim().is_empty() {
        info.sessions = serde_json::from_str(sessions_json.trim()).unwrap_or_default();
    }
    info.can_install = platform_matches(&info.os, &info.arch);
    Some(info)
}

/// Whether a host reporting `os` and `arch` (from `uname`) can run this program.
pub fn platform_matches(os: &str, arch: &str) -> bool {
    let local_os = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "Darwin",
        other => other,
    };
    let arch = match arch {
        "arm64" => "aarch64",
        "amd64" => "x86_64",
        other => other,
    };
    os == local_os && arch == std::env::consts::ARCH
}

/// Returns the path of a compatible worker on the remote host, copying this program there
/// first if needed.
pub fn ensure_worker(target: &SshTarget, info: &RemoteInfo) -> Result<String> {
    if let Some(worker) = &info.worker {
        return Ok(worker.clone());
    }
    if !info.can_install {
        bail!(
            "{} ({} {}).",
            text(
                "There is no compatible ferry-ssh-worker on the remote host, and this one cannot run there. Install Ferry or ferry-ssh-worker on it",
                "远程主机上没有兼容的 ferry-ssh-worker，本机这份也不能在那里运行。请先在远程主机上安装 Ferry 或 ferry-ssh-worker",
            ),
            info.os,
            info.arch
        );
    }
    install(target, info)
}

fn install(target: &SshTarget, info: &RemoteInfo) -> Result<String> {
    let exe: PathBuf = std::env::current_exe().context("could not find this program")?;
    let binary =
        std::fs::read(&exe).with_context(|| format!("could not read {}", exe.display()))?;
    let script = format!(
        r#"set -e; d="$HOME/{INSTALL_DIR}"; mkdir -p "$d"; chmod 700 "$HOME/.ferry-ssh-worker"; t="$d/.upload.$$"; cat > "$t"; chmod 755 "$t"; mv -f "$t" "$d/ferry-ssh-worker""#
    );
    let mut child = target
        .command(&["-T"], &single_quoted(&script))
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {}", target.program))?;
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(&binary)
        .context("could not upload ferry-ssh-worker")?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!(
            "could not install ferry-ssh-worker on the remote host: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    Ok(format!("{}/{INSTALL_DIR}/ferry-ssh-worker", info.home))
}

/// Quotes a path for the remote login shell (sh, bash, zsh and fish alike).
pub fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', r"'\''"))
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
