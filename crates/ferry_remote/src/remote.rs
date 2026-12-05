//! Reaching the remote host over SSH: finding a compatible `ferry-remote` there,
//! installing this one when there is none, and running its proxy.

use std::io::Write as _;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

use anyhow::{bail, Context as _, Result};
use base64::Engine as _;
use serde::Serialize;

use crate::protocol::{SessionInfo, PROTOCOL_VERSION};
use crate::terminal::text;

/// Where the worker installs itself on remote hosts, relative to the home directory.
pub const INSTALL_DIR: &str = ".ferry-remote/bin";

/// What `os` is for a Windows host. Unix hosts report `uname -s`.
pub const WINDOWS: &str = "Windows";

const BEGIN: &str = "FSW-PROBE";
const SESSIONS: &str = "FSW-SESSIONS";
const END: &str = "FSW-END";
/// What the bootstrap prints before it becomes the proxy (see [`bootstrap_command`]).
pub const PROXY_MARKER: &str = "FSW-PROXY";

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
    /// `uname -s`, such as `Linux` or `Darwin`, or [`WINDOWS`].
    pub os: String,
    /// `uname -m`, such as `x86_64` or `arm64`; on Windows `AMD64` or `ARM64`.
    pub arch: String,
    pub home: String,
    /// The login shell; on Windows the shell the SSH server runs commands with (`cmd.exe`
    /// unless set otherwise).
    pub login_shell: String,
    /// What `hostname` says on the host, as shells there report it to the terminal.
    #[serde(default)]
    pub hostname: String,
    /// The login name on the host.
    #[serde(default)]
    pub user: String,
    /// The hash of the host's machine id (see [`crate::identity`]); the id itself is not kept.
    #[serde(default)]
    pub machine_hash: Option<String>,
    /// A compatible `ferry-remote` on the host.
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
    /// `$SSH_CONNECTION` there: the client's and the server's address and port as the SSH
    /// server saw them.
    #[serde(skip)]
    pub ssh_connection: Option<String>,
}

/// The shell that the remote host's SSH server runs commands with.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CommandShell {
    /// sh, bash, zsh or fish.
    Posix,
    /// `cmd.exe`, the Windows OpenSSH server's default.
    Cmd,
    PowerShell,
}

impl RemoteInfo {
    pub fn is_windows(&self) -> bool {
        self.os == WINDOWS
    }

    pub fn command_shell(&self) -> CommandShell {
        if !self.is_windows() {
            return CommandShell::Posix;
        }
        let shell = self.login_shell.to_lowercase();
        if shell.contains("powershell") || shell.contains("pwsh") {
            CommandShell::PowerShell
        } else {
            CommandShell::Cmd
        }
    }

    /// The remote command that runs the worker at `worker` with `args`.
    pub fn worker_command(&self, worker: &str, args: &[&str]) -> String {
        worker_command(self.command_shell(), worker, args)
    }

    /// The address the SSH client reached the host at, as the host saw it.
    pub fn server_ip(&self) -> Option<std::net::IpAddr> {
        self.ssh_connection
            .as_deref()?
            .split_whitespace()
            .nth(2)?
            .parse()
            .ok()
    }
}

/// The command that runs the worker at `worker` with `args` under `shell`.
pub fn worker_command(shell: CommandShell, worker: &str, args: &[&str]) -> String {
    let is_plain = |arg: &str| {
        !arg.is_empty()
            && arg
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, '.' | '_' | '-'))
    };
    let args: Vec<String> = args
        .iter()
        .map(|arg| match shell {
            _ if is_plain(arg) => (*arg).to_owned(),
            CommandShell::Posix => quote(arg),
            CommandShell::Cmd => format!("\"{}\"", arg.replace('"', "")),
            CommandShell::PowerShell => format!("'{}'", arg.replace('\'', "''")),
        })
        .collect();
    let args = args.join(" ");
    match shell {
        CommandShell::Posix => format!("{} {args}", quote(worker)),
        // The Windows OpenSSH server runs it as `cmd.exe /c "<command>"`.
        CommandShell::Cmd => format!("\"{worker}\" {args}"),
        CommandShell::PowerShell => format!("& '{}' {args}", worker.replace('\'', "''")),
    }
}

impl SshTarget {
    /// An `ssh` command for this target that runs `remote_command`. A `RemoteCommand` set for
    /// the host in the SSH configuration is left out: `ssh` refuses to run with both, and it is
    /// what new sessions run instead (see [`ssh_settings`]).
    pub fn command(&self, extra_options: &[&str], remote_command: &str) -> Command {
        let mut command = Command::new(&self.program);
        command
            .args(["-o", "RemoteCommand=none"])
            .args(&self.options)
            .args(extra_options)
            .arg(&self.destination)
            .arg("--")
            .arg(remote_command);
        command
    }
}

/// What the SSH configuration says about the target's host.
#[derive(Clone, Debug, Default)]
pub struct SshSettings {
    /// The `RemoteCommand` set for the host, which a new session runs in its shell when it
    /// starts (for example `cd ~/repos`).
    pub remote_command: Option<String>,
    /// The host name `ssh` connects to, after aliases.
    pub hostname: Option<String>,
}

/// Reads the SSH configuration for the target with `ssh -G`.
pub fn ssh_settings(target: &SshTarget) -> SshSettings {
    let output = run_to_completion(
        Command::new(&target.program)
            .arg("-G")
            .args(&target.options)
            .arg(&target.destination),
    );
    let Ok(output) = output else {
        return SshSettings::default();
    };
    if !output.status.success() {
        return SshSettings::default();
    }
    let config = String::from_utf8_lossy(&output.stdout);
    SshSettings {
        remote_command: parse_remote_command(&config),
        hostname: config.lines().find_map(|line| {
            let (key, value) = line.split_once(' ')?;
            key.eq_ignore_ascii_case("hostname")
                .then(|| value.trim().to_owned())
                .filter(|value| !value.is_empty())
        }),
    }
}

/// The `remotecommand` line of what `ssh -G` prints, unless it is unset.
pub(crate) fn parse_remote_command(config: &str) -> Option<String> {
    config.lines().find_map(|line| {
        let (key, value) = line.split_once(' ')?;
        let value = value.trim();
        (key.eq_ignore_ascii_case("remotecommand") && !value.is_empty() && value != "none")
            .then(|| value.to_owned())
    })
}

/// The check run on the remote host under `sh`. It must not contain single quotes.
fn probe_script() -> String {
    format!("{}\n{}", probe_header(), probe_footer())
}

/// The part of the check that finds the worker, leaving it in `$found` and its
/// `protocol-version` in `$foundv`.
fn probe_header() -> String {
    format!(
        r#"echo {BEGIN}
echo "os=$(uname -s)"
echo "arch=$(uname -m)"
echo "home=$HOME"
echo "shell=$SHELL"
echo "hostname=$(hostname 2>/dev/null || uname -n)"
echo "user=$(id -un 2>/dev/null || whoami)"
echo "machineid=$( (cat /etc/machine-id || cat /var/lib/dbus/machine-id) 2>/dev/null | head -n 1)$(ioreg -rd1 -c IOPlatformExpertDevice 2>/dev/null | sed -n "s/.*\"IOPlatformUUID\" = \"\([^\"]*\)\".*/\1/p")"
echo "sshconn=$SSH_CONNECTION"
found=
foundv=
for c in "$HOME/{INSTALL_DIR}/ferry-remote" "$(command -v ferry-remote 2>/dev/null)" /opt/ferry/ferry-remote /Applications/Ferry.app/Contents/MacOS/ferry-remote "$HOME/Applications/Ferry.app/Contents/MacOS/ferry-remote"; do
  if [ -n "$c" ] && [ -x "$c" ]; then
    v=$("$c" protocol-version 2>/dev/null)
    echo "candidate=$v|$c"
    case "$v" in "{PROTOCOL_VERSION} "*) if [ -z "$found" ]; then found="$c"; foundv="$v"; fi ;; esac
  fi
done"#
    )
}

/// The end of the check: the sessions of the worker found.
fn probe_footer() -> String {
    format!(
        r#"echo {SESSIONS}
if [ -n "$found" ]; then "$found" list 2>/dev/null; fi
echo
echo {END}"#
    )
}

/// The command of the first SSH connection to a POSIX host: the check, and when it finds a
/// worker of exactly this version, the proxy right away, so that attaching takes one SSH
/// connection instead of two. Otherwise it ends like the check, and the client installs or
/// updates the worker as before. It prints `proxy=PATH` and [`PROXY_MARKER`] on lines of
/// their own before the proxy starts.
pub fn bootstrap_command() -> String {
    let version = env!("CARGO_PKG_VERSION");
    single_quoted(&format!(
        r#"{}
if [ -n "$found" ] && [ "$foundv" = "{PROTOCOL_VERSION} {version}" ]; then echo "proxy=$found"; echo {PROXY_MARKER}; exec "$found" proxy; fi
{}"#,
        probe_header(),
        probe_footer()
    ))
}

/// What the bootstrap printed before the proxy started: the host and the worker found.
pub fn parse_bootstrap(stdout: &str) -> Option<(RemoteInfo, String)> {
    let worker = stdout
        .lines()
        .find_map(|line| line.trim().strip_prefix("proxy="))?
        .to_owned();
    let mut info = parse_probe(&format!("{stdout}\n{SESSIONS}\n{END}\n"))?;
    info.worker = Some(worker.clone());
    Some((info, worker))
}

/// The check run on a Windows host under PowerShell, printing what [`probe_script`] does.
fn windows_probe_script() -> String {
    format!(
        r#"$ErrorActionPreference = 'SilentlyContinue'
$ProgressPreference = 'SilentlyContinue'
[Console]::OutputEncoding = New-Object System.Text.UTF8Encoding $false
'{BEGIN}'
'os={WINDOWS}'
$arch = $env:PROCESSOR_ARCHITEW6432
if (-not $arch) {{ $arch = $env:PROCESSOR_ARCHITECTURE }}
"arch=$arch"
"home=$env:USERPROFILE"
$shell = (Get-ItemProperty -Path 'HKLM:\SOFTWARE\OpenSSH' -Name DefaultShell).DefaultShell
if (-not $shell) {{ $shell = 'cmd.exe' }}
"shell=$shell"
"hostname=$([System.Net.Dns]::GetHostName())"
"user=$env:USERNAME"
"machineid=$((Get-ItemProperty -Path 'HKLM:\SOFTWARE\Microsoft\Cryptography' -Name MachineGuid -ErrorAction SilentlyContinue).MachineGuid)"
"sshconn=$env:SSH_CONNECTION"
$found = $null
$candidates = @(
  (Join-Path $env:USERPROFILE '.ferry-remote\bin\ferry-remote.exe'),
  (Get-Command ferry-remote.exe -CommandType Application | Select-Object -First 1).Source,
  (Join-Path $env:LOCALAPPDATA 'Programs\Ferry\ferry-remote.exe'),
  (Join-Path $env:ProgramFiles 'Ferry\ferry-remote.exe')
)
foreach ($c in $candidates) {{
  if ($c -and (Test-Path -LiteralPath $c -PathType Leaf)) {{
    $v = ((& $c protocol-version) | Out-String).Trim()
    "candidate=$v|$c"
    if (-not $found -and $v -like '{PROTOCOL_VERSION} *') {{ $found = $c }}
  }}
}}
'{SESSIONS}'
if ($found) {{ & $found list }}
''
'{END}'
"#
    )
}

/// A command that runs the PowerShell `script` from cmd and PowerShell alike. Progress is not
/// shown: with its output going to a pipe, PowerShell would print progress records as CLIXML,
/// such as the one it writes while loading a module for the first time.
pub(crate) fn powershell_command(script: &str) -> String {
    let script = format!("$ProgressPreference = 'SilentlyContinue'\n{script}");
    let utf16: Vec<u8> = script.encode_utf16().flat_map(u16::to_le_bytes).collect();
    format!(
        "powershell -NoProfile -NonInteractive -ExecutionPolicy Bypass -EncodedCommand {}",
        base64::engine::general_purpose::STANDARD.encode(utf16)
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
        "ferry-remote-{}-{}.out",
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

pub(crate) fn single_quoted(script: &str) -> String {
    debug_assert!(!script.contains('\''));
    format!("sh -c '{script}'")
}

/// Checks the remote host. `batch` makes `ssh` fail instead of asking for anything.
pub fn probe(target: &SshTarget, batch: bool) -> Result<RemoteInfo> {
    let mut options = vec!["-T"];
    if batch {
        options.extend(["-o", "BatchMode=yes"]);
    }
    probe_with(|command| {
        let output = run_to_completion(&mut target.command(&options, command))
            .with_context(|| format!("could not run {}", target.program))?;
        Ok(CommandOutput {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    })
}

/// What a command run on the remote host printed, and how it ended.
pub struct CommandOutput {
    /// The exit code; 255 (as from ssh) when the host could not be reached or logged into.
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Checks the remote host, running commands on it with `run`.
pub fn probe_with(mut run: impl FnMut(&str) -> Result<CommandOutput>) -> Result<RemoteInfo> {
    let output = run(&single_quoted(&probe_script()))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    if let Some(info) = parse_probe(&stdout) {
        return Ok(info);
    }
    // Logged in, but without `sh`: perhaps a Windows host. `ssh` ends with 255 when it could
    // not log in at all.
    if output.code != Some(255) {
        let windows = run(&powershell_command(&windows_probe_script()))?;
        if let Some(info) = parse_probe(&String::from_utf8_lossy(&windows.stdout)) {
            return Ok(info);
        }
    }
    let stderr = String::from_utf8_lossy(&output.stderr);
    let detail = stderr
        .lines()
        .rfind(|line| !line.trim().is_empty())
        .unwrap_or("ssh ended without output");
    bail!("{detail}")
}

/// What the first connection's check printed (see [`bootstrap_command`]), when it ran.
pub fn parse_checked(stdout: &str) -> Option<RemoteInfo> {
    parse_probe(stdout)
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
            "user" => info.user = value.trim().to_owned(),
            "machineid" => info.machine_hash = crate::identity::hash_machine_id(value),
            "sshconn" if !value.trim().is_empty() => {
                info.ssh_connection = Some(value.trim().to_owned())
            }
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
/// resources): `ferry-remote-binaries/<platform>/ferry-remote`.
pub const BINARIES_DIR: &str = "ferry-remote-binaries";

/// The name of a platform in [`BINARIES_DIR`], such as `linux-x86_64`, `darwin-arm64` or
/// `windows-x86_64`, for what `uname -s` and `uname -m` report (or the Windows check does).
pub fn platform_key(os: &str, arch: &str) -> Option<String> {
    let os = match os {
        "Linux" => "linux",
        "Darwin" => "darwin",
        WINDOWS => "windows",
        _ => return None,
    };
    let arch = match (os, arch.to_ascii_lowercase().as_str()) {
        ("darwin", "arm64" | "aarch64") => "arm64",
        ("linux" | "windows", "arm64" | "aarch64") => "aarch64",
        (_, "x86_64" | "amd64") => "x86_64",
        _ => return None,
    };
    Some(format!("{os}-{arch}"))
}

/// The worker's file name on a host reporting `os`.
pub fn binary_name(os: &str) -> &'static str {
    if os == WINDOWS {
        "ferry-remote.exe"
    } else {
        "ferry-remote"
    }
}

/// A worker that runs on a host reporting `os` and `arch`: this program when the platform
/// matches, else one from [`BINARIES_DIR`] (or `$FERRY_REMOTE_BINARIES`).
pub fn local_binary_for(os: &str, arch: &str) -> Option<PathBuf> {
    let exe = std::env::current_exe().ok()?;
    if platform_matches(os, arch) {
        return Some(exe);
    }
    let dir = exe.parent()?;
    let mut roots: Vec<PathBuf> = std::env::var_os("FERRY_REMOTE_BINARIES")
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
        .map(|root| root.join(&key).join(binary_name(os)))
        .find(|path| path.is_file())
}

/// Whether a host reporting `os` and `arch` (from `uname`) can run this program.
pub fn platform_matches(os: &str, arch: &str) -> bool {
    let local_os = match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "Darwin",
        "windows" => WINDOWS,
        other => other,
    };
    let arch = arch.to_ascii_lowercase();
    let arch = match arch.as_str() {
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
                "There is no compatible ferry-remote on the remote host, and none for its platform is at hand here. Install Ferry or ferry-remote on it",
                "远程主机上没有兼容的 ferry-remote，本机也没有适合它平台的版本。请先在远程主机上安装 Ferry 或 ferry-remote",
            ),
            info.os,
            info.arch
        );
    }
    install(target, info, batch)
}

fn install(target: &SshTarget, info: &RemoteInfo, batch: bool) -> Result<String> {
    let exe = local_binary_for(&info.os, &info.arch)
        .context("no ferry-remote for the remote host's platform")?;
    let binary =
        std::fs::read(&exe).with_context(|| format!("could not read {}", exe.display()))?;
    let command = if info.is_windows() {
        powershell_command(WINDOWS_INSTALL_SCRIPT)
    } else {
        single_quoted(&format!(
            r#"set -e; d="$HOME/{INSTALL_DIR}"; mkdir -p "$d"; chmod 700 "$HOME/.ferry-remote"; t="$d/.upload.$$"; cat > "$t"; chmod 755 "$t"; mv -f "$t" "$d/ferry-remote""#
        ))
    };
    let mut options = vec!["-T"];
    if batch {
        options.extend(["-o", "BatchMode=yes"]);
    }
    let mut child = target
        .command(&options, &command)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {}", target.program))?;
    child
        .stdin
        .take()
        .expect("stdin is piped")
        .write_all(&upload_data(info, binary))
        .context("could not upload ferry-remote")?;
    let output = child.wait_with_output()?;
    if !output.status.success() {
        bail!(
            "could not install ferry-remote on the remote host: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        );
    }
    if info.is_windows() {
        return Ok(format!(
            r"{}\{}\ferry-remote.exe",
            info.home,
            INSTALL_DIR.replace('/', r"\")
        ));
    }
    Ok(format!("{}/{INSTALL_DIR}/ferry-remote", info.home))
}

/// What to send to the install command: the binary itself, or for Windows hosts the binary
/// in base64 lines, because PowerShell reads its redirected stdin as text itself.
fn upload_data(info: &RemoteInfo, binary: Vec<u8>) -> Vec<u8> {
    if !info.is_windows() {
        return binary;
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(binary);
    let mut lines = Vec::with_capacity(encoded.len() + encoded.len() / 76 + 1);
    for line in encoded.as_bytes().chunks(76) {
        lines.extend_from_slice(line);
        lines.push(b'\n');
    }
    lines
}

/// Saves the worker sent in base64 lines on stdin on a Windows host. A worker that is running
/// cannot be overwritten there, but it can be renamed, so an older one is moved aside first
/// and removed once it no longer runs.
const WINDOWS_INSTALL_SCRIPT: &str = r#"$ErrorActionPreference = 'Stop'
$dir = Join-Path $env:USERPROFILE '.ferry-remote\bin'
New-Item -ItemType Directory -Force -Path $dir | Out-Null
$upload = Join-Path $dir ".upload.$PID"
$bytes = [Convert]::FromBase64String((($input | ForEach-Object { $_ }) -join ''))
[System.IO.File]::WriteAllBytes($upload, $bytes)
$worker = Join-Path $dir 'ferry-remote.exe'
if (Test-Path -LiteralPath $worker) {
  Move-Item -LiteralPath $worker -Destination "$worker.$PID.old" -Force
}
Move-Item -LiteralPath $upload -Destination $worker -Force
# An old worker still running (such as a daemon with sessions) cannot be deleted yet; the
# next install tries again. That failure would still make PowerShell exit with 1.
Get-ChildItem -LiteralPath $dir -Filter '*.old' | Remove-Item -Force -ErrorAction SilentlyContinue
exit 0
"#;

/// Quotes a path for the remote login shell (sh, bash, zsh and fish alike).
pub fn quote(path: &str) -> String {
    format!("'{}'", path.replace('\'', r"'\''"))
}

#[cfg(test)]
#[path = "remote_tests.rs"]
mod tests;
