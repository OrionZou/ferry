//! Reaching the remote host over SSH: finding a compatible `ferry-ssh-worker` there,
//! installing this one when there is none, and running its proxy.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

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
    /// What `hostname` says on the host, as shells there report it to the terminal.
    #[serde(default)]
    pub hostname: String,
    /// A compatible `ferry-ssh-worker` on the host.
    pub worker: Option<String>,
    /// The version of that worker.
    #[serde(default)]
    pub worker_version: Option<String>,
    /// That worker is older than this program, which can replace it.
    #[serde(default)]
    pub worker_outdated: bool,
    /// Whether a worker for the host's platform is at hand here to copy there.
    pub can_install: bool,
    /// Whether this check installed the worker there.
    #[serde(default)]
    pub installed_now: bool,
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
echo "hostname=$(hostname 2>/dev/null || uname -n)"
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

/// Runs `command` (an `ssh`) with no input and returns what it printed.
///
/// On Windows, `ssh.exe` without a console of its own (as when Ferry checks a host in the
/// background) does not exit while its stdout is a pipe, so stdout goes to a file there.
pub fn run_to_completion(command: &mut Command) -> std::io::Result<Output> {
    command.stdin(Stdio::null()).stderr(Stdio::piped());
    if !cfg!(windows) {
        return command.output();
    }
    let path = std::env::temp_dir().join(format!(
        "ferry-ssh-worker-{}-{}.out",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|time| time.as_nanos())
            .unwrap_or_default()
    ));
    let file = std::fs::File::create(&path)?;
    let result = command.stdout(file).output().and_then(|mut output| {
        output.stdout = std::fs::read(&path)?;
        Ok(output)
    });
    let _ = std::fs::remove_file(&path);
    result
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
    let output = run_to_completion(&mut target.command(&options, &single_quoted(&probe_script())))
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
            "hostname" => info.hostname = value.to_owned(),
            "candidate" => {
                let Some((version, path)) = value.split_once('|') else {
                    continue;
                };
                let mut words = version.split_whitespace();
                let protocol = words.next();
                if info.worker.is_none() && protocol == Some(&PROTOCOL_VERSION.to_string()) {
                    info.worker = Some(path.to_owned());
                    info.worker_version = words.next().map(str::to_owned);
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
    info.can_install = local_binary_for(&info.os, &info.arch).is_some();
    info.worker_outdated = info.worker_version.as_deref().is_some_and(|version| {
        crate::protocol::is_older_version(version, env!("CARGO_PKG_VERSION"))
    });
    Some(info)
}

/// Where workers for other platforms are kept, next to this program (or in the macOS app's
/// resources): `ferry-ssh-worker-binaries/<platform>/ferry-ssh-worker`.
pub const BINARIES_DIR: &str = "ferry-ssh-worker-binaries";

/// The name of a platform in [`BINARIES_DIR`], such as `linux-x86_64` or `darwin-arm64`, for
/// what `uname -s` and `uname -m` report.
pub fn platform_key(os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "Linux" => "linux",
        "Darwin" => "darwin",
        _ => return None,
    };
    let arch = match (os, arch) {
        ("darwin", "arm64" | "aarch64") => "arm64",
        ("linux", "arm64" | "aarch64") => "aarch64",
        (_, "x86_64" | "amd64") => "x86_64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

/// A worker that runs on a host reporting `os` and `arch`: this program when the platform
/// matches, else one from [`BINARIES_DIR`] (or `$FERRY_SSH_WORKER_BINARIES`).
pub fn local_binary_for(os: &str, arch: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if platform_matches(os, arch) {
        return Some(exe);
    }
    let dir = exe.parent()?;
    let mut roots: Vec<PathBuf> = std::env::var_os("FERRY_SSH_WORKER_BINARIES")
        .map(PathBuf::from)
        .into_iter()
        .collect();
    roots.push(dir.join(BINARIES_DIR));
    roots.push(dir.join("../Resources").join(BINARIES_DIR));
    find_binary(&roots, os, arch)
}

/// The worker for a host reporting `os` and `arch` in the first of `roots` that has one.
pub(crate) fn find_binary(roots: &[PathBuf], os: &str, arch: &str) -> Option<PathBuf> {
    let key = platform_key(os, arch)?;
    roots
        .iter()
        .map(|root| root.join(&key).join("ferry-ssh-worker"))
        .find(|path| path.is_file())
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

/// Returns the path of a compatible worker on the remote host, copying one there first if
/// needed. `batch` makes `ssh` fail instead of asking for anything.
pub fn ensure_worker(target: &SshTarget, info: &RemoteInfo, batch: bool) -> Result<String> {
    if let Some(worker) = &info.worker {
        // An older worker is replaced when a current one for the platform is at hand.
        if !(info.worker_outdated && info.can_install) {
            return Ok(worker.clone());
        }
    }
    if !info.can_install {
        bail!(
            "{} ({} {}).",
            text(
                "There is no compatible ferry-ssh-worker on the remote host, and none for its platform is at hand here. Install Ferry or ferry-ssh-worker on it",
                "远程主机上没有兼容的 ferry-ssh-worker，本机也没有适合它平台的版本。请先在远程主机上安装 Ferry 或 ferry-ssh-worker",
            ),
            info.os,
            info.arch
        );
    }
    install(target, info, batch)
}

fn install(target: &SshTarget, info: &RemoteInfo, batch: bool) -> Result<String> {
    let exe = local_binary_for(&info.os, &info.arch)
        .context("no ferry-ssh-worker for the remote host's platform")?;
    let binary =
        std::fs::read(&exe).with_context(|| format!("could not read {}", exe.display()))?;
    let script = format!(
        r#"set -e; d="$HOME/{INSTALL_DIR}"; mkdir -p "$d"; chmod 700 "$HOME/.ferry-ssh-worker"; t="$d/.upload.$$"; cat > "$t"; chmod 755 "$t"; mv -f "$t" "$d/ferry-ssh-worker""#
    );
    let mut options = vec!["-T"];
    if batch {
        options.extend(["-o", "BatchMode=yes"]);
    }
    let mut child = target
        .command(&options, &single_quoted(&script))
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
