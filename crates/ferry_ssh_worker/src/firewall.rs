//! Letting the daemon's UDP ports through the remote host's firewall.
//!
//! The client cannot tell from here why UDP did not get through: the host's own firewall, a
//! cloud provider's security group, or a network on the way that drops UDP. Only the first
//! can be changed from the host, and only as root. So when UDP did not get through to a host,
//! the client remembers it, and the next time it connects there it offers to check the host's
//! firewall and let the ports through, which takes the user's `sudo` password there. The user
//! can also do that any time with `ferry-ssh-worker open-udp DESTINATION`.

use std::fs;
use std::io::{self, BufRead as _, IsTerminal as _, Read as _, Write as _};
use std::path::PathBuf;
use std::process::Stdio;

use anyhow::{Context as _, Result};
use base64::Engine as _;

use crate::daemon::home_dir;
use crate::remote::{self, powershell_command, single_quoted, RemoteInfo, SshTarget};
use crate::terminal::text;
use crate::udp_server::DEFAULT_PORTS;

/// What the scripts print before the result, on a line of its own.
const RESULT: &str = "FSW-FW";

/// What a check of the host's firewall found and did.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    /// A firewall was on and now lets the ports through (`temporary`: until the next reboot).
    Opened { firewall: String, temporary: bool },
    /// A firewall is on and already let the ports through.
    AlreadyOpen { firewall: String },
    /// No firewall on the host blocks them: something between here and there does.
    NoneFound,
    /// A firewall is on, but not one this knows how to change.
    Unsupported { firewall: String },
    /// Changing the firewall takes an administrator, which the SSH user is not.
    NeedsAdmin,
}

impl Outcome {
    /// Parses the line the scripts print, such as `FSW-FW opened ufw`.
    pub(crate) fn parse(output: &str) -> Option<Outcome> {
        let line = output
            .lines()
            .rev()
            .find_map(|line| line.trim().strip_prefix(RESULT))?;
        let mut words = line.split_whitespace();
        let what = words.next()?;
        let firewall = words.next().unwrap_or_default().to_owned();
        Some(match what {
            "opened" => Outcome::Opened {
                firewall,
                temporary: false,
            },
            "opened-temporary" => Outcome::Opened {
                firewall,
                temporary: true,
            },
            "already" => Outcome::AlreadyOpen { firewall },
            "none" => Outcome::NoneFound,
            "unsupported" => Outcome::Unsupported { firewall },
            "needs-admin" => Outcome::NeedsAdmin,
            _ => return None,
        })
    }

    /// What to tell the user.
    pub fn describe(&self) -> String {
        let (first, last) = DEFAULT_PORTS;
        let outside = (
            format!("If UDP still does not get through, something outside the host blocks it: let UDP {first}-{last} in through the cloud provider's security group, or the network does not allow UDP."),
            format!("如果 UDP 仍然不通，就是主机之外挡住了：请在云服务商的安全组里放行 UDP {first}-{last}，或者当前网络不允许 UDP。"),
        );
        let (english, chinese) = match self {
            Outcome::Opened {
                firewall,
                temporary: false,
            } => (
                format!("The host's firewall now lets UDP {first}-{last} through ({firewall})."),
                format!("已在远程主机的防火墙放行 UDP {first}-{last}（{firewall}）。"),
            ),
            Outcome::Opened {
                firewall,
                temporary: true,
            } => (
                format!("The host's firewall now lets UDP {first}-{last} through ({firewall}), until it restarts: no way to save its rules was found."),
                format!("已在远程主机的防火墙放行 UDP {first}-{last}（{firewall}），但没有找到保存规则的方法，主机重启后会失效。"),
            ),
            Outcome::AlreadyOpen { firewall } => (
                format!("The host's firewall already lets UDP {first}-{last} through ({firewall}). {}", outside.0),
                format!("远程主机的防火墙已经放行了 UDP {first}-{last}（{firewall}）。{}", outside.1),
            ),
            Outcome::NoneFound => (
                format!("No firewall on the host blocks UDP. {}", outside.0),
                format!("远程主机上没有防火墙挡住 UDP。{}", outside.1),
            ),
            Outcome::Unsupported { firewall } => (
                format!("The host's firewall ({firewall}) is not one this can change; let UDP {first}-{last} in there yourself. {}", outside.0),
                format!("无法自动修改远程主机的这种防火墙（{firewall}），请手动放行 UDP {first}-{last}。{}", outside.1),
            ),
            Outcome::NeedsAdmin => (
                "Changing the host's firewall takes an administrator; connect as one and run this again.".to_owned(),
                "修改远程主机的防火墙需要管理员权限，请用管理员账户连接后再运行。".to_owned(),
            ),
        };
        text(&english, &chinese).to_owned()
    }
}

/// The check run as root on a POSIX host. `worker` is the worker's path there, for the macOS
/// application firewall, which lets programs through rather than ports.
fn posix_script(worker: Option<&str>) -> String {
    let (first, last) = DEFAULT_PORTS;
    let worker = worker.map(remote::quote).unwrap_or_else(|| "''".to_owned());
    format!(
        r#"r() {{ echo "{RESULT} $*"; exit 0; }}
if command -v ufw >/dev/null 2>&1 && ufw status 2>/dev/null | grep -q "^Status: active"; then
  if ufw status | grep -q "^{first}:{last}/udp .*ALLOW"; then r already ufw; fi
  ufw allow {first}:{last}/udp comment ferry-ssh-worker >/dev/null && r opened ufw
  exit 1
fi
if command -v firewall-cmd >/dev/null 2>&1 && firewall-cmd --state >/dev/null 2>&1; then
  if firewall-cmd --query-port={first}-{last}/udp >/dev/null 2>&1; then r already firewalld; fi
  firewall-cmd --permanent --add-port={first}-{last}/udp >/dev/null && firewall-cmd --add-port={first}-{last}/udp >/dev/null && r opened firewalld
  exit 1
fi
if [ "$(uname -s)" = Darwin ]; then
  f=/usr/libexec/ApplicationFirewall/socketfilterfw
  if [ -x "$f" ] && "$f" --getglobalstate 2>/dev/null | grep -q enabled; then
    w={worker}
    if "$f" --getblockall 2>/dev/null | grep -qi "enabled"; then r unsupported macos-block-all; fi
    if [ -z "$w" ]; then r unsupported macos; fi
    "$f" --add "$w" >/dev/null && "$f" --unblockapp "$w" >/dev/null && r opened macos
    exit 1
  fi
  r none
fi
blocking=
opened=
for t in iptables ip6tables; do
  command -v $t >/dev/null 2>&1 || continue
  rules=$($t -S INPUT 2>/dev/null) || continue
  if printf "%s\n" "$rules" | grep -Eq "^-P INPUT (DROP|REJECT)|-j (DROP|REJECT)"; then
    blocking=1
    if ! $t -C INPUT -p udp --dport {first}:{last} -j ACCEPT 2>/dev/null; then
      $t -I INPUT -p udp --dport {first}:{last} -j ACCEPT || exit 1
      opened=1
    fi
  fi
done
if [ -n "$opened" ]; then
  if command -v netfilter-persistent >/dev/null 2>&1 && netfilter-persistent save >/dev/null 2>&1; then r opened iptables; fi
  if [ -x /usr/libexec/iptables/iptables.init ] && /usr/libexec/iptables/iptables.init save >/dev/null 2>&1; then r opened iptables; fi
  r opened-temporary iptables
fi
if [ -n "$blocking" ]; then r already iptables; fi
if command -v nft >/dev/null 2>&1 && nft list ruleset 2>/dev/null | grep -q "hook input.*policy drop"; then r unsupported nftables; fi
r none"#
    )
}

/// The check run on a Windows host under PowerShell.
fn windows_script() -> String {
    let (first, last) = DEFAULT_PORTS;
    format!(
        r#"$ErrorActionPreference = 'Stop'
function Report-Result($what) {{ "{RESULT} $what"; exit 0 }}
if (-not (Get-NetFirewallProfile | Where-Object {{ $_.Enabled }})) {{ Report-Result 'none' }}
if (Get-NetFirewallRule -Name 'ferry-ssh-worker-udp' -ErrorAction SilentlyContinue) {{ Report-Result 'already windows' }}
$admin = ([Security.Principal.WindowsPrincipal][Security.Principal.WindowsIdentity]::GetCurrent()).IsInRole([Security.Principal.WindowsBuiltInRole]::Administrator)
if (-not $admin) {{ Report-Result 'needs-admin' }}
New-NetFirewallRule -Name 'ferry-ssh-worker-udp' -DisplayName 'ferry-ssh-worker UDP' -Direction Inbound -Protocol UDP -LocalPort {first}-{last} -Action Allow | Out-Null
Report-Result 'opened windows'
"#
    )
}

/// The command that runs the check on the host, as root on POSIX hosts.
fn remote_command(info: &RemoteInfo) -> String {
    if info.is_windows() {
        return powershell_command(&windows_script());
    }
    let script =
        base64::engine::general_purpose::STANDARD.encode(posix_script(info.worker.as_deref()));
    let asking = text(
        "Checking the firewall as root:",
        "需要 root 权限检查防火墙：",
    );
    single_quoted(&format!(
        r#"s=$(printf %s {script} | base64 -d 2>/dev/null || printf %s {script} | base64 -D); if [ "$(id -u)" = 0 ]; then sh -c "$s"; elif command -v sudo >/dev/null 2>&1; then echo "{asking}" >&2; sudo sh -c "$s"; else echo "{RESULT} needs-admin"; fi"#
    ))
}

/// Checks the host's firewall and lets the daemon's UDP ports through it. It may ask for the
/// user's password there, so it needs the terminal.
pub fn open_udp(target: &SshTarget) -> Result<Outcome> {
    let info = remote::probe(target, false)?;
    // `sudo` asks for the password on a terminal; over `-t` its prompt comes on stdout.
    let tty = if info.is_windows() { "-T" } else { "-t" };
    let mut child = target
        .command(&[tty, "-o", "LogLevel=ERROR"], &remote_command(&info))
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped())
        .spawn()
        .with_context(|| format!("could not run {}", target.program))?;
    let mut stdout = child.stdout.take().expect("stdout is piped");
    let mut relay = Relay::default();
    let mut buffer = [0; 4096];
    loop {
        match stdout.read(&mut buffer) {
            Ok(0) | Err(_) => break,
            Ok(n) => relay.push(&buffer[..n], &mut io::stdout()),
        }
    }
    let _ = child.wait();
    let printed = relay.finish();
    match Outcome::parse(&printed) {
        Some(outcome) => Ok(outcome),
        None => {
            let printed = printed.trim();
            anyhow::bail!(
                "{}{}{printed}",
                text(
                    "could not change the host's firewall",
                    "未能修改远程主机的防火墙"
                ),
                if printed.is_empty() { "" } else { ": " },
            )
        }
    }
}

/// Passes what the host prints on to the user, such as `sudo`'s prompt, keeping back the
/// result lines.
#[derive(Default)]
pub(crate) struct Relay {
    /// The start of a line that may turn out to be a result line.
    pending: Vec<u8>,
    /// Whether the current line was shown in part already.
    line_shown: bool,
    pub(crate) results: String,
}

impl Relay {
    pub(crate) fn push(&mut self, bytes: &[u8], out: &mut impl io::Write) {
        for &byte in bytes {
            if self.line_shown {
                let _ = out.write_all(&[byte]);
                self.line_shown = byte != b'\n';
                continue;
            }
            self.pending.push(byte);
            let text = String::from_utf8_lossy(&self.pending);
            let trimmed = text.trim_start_matches('\r');
            if byte == b'\n' {
                if trimmed.starts_with(RESULT) {
                    self.results.push_str(trimmed);
                } else {
                    let _ = out.write_all(&self.pending);
                }
                self.pending.clear();
            } else if !RESULT.starts_with(trimmed) && !trimmed.starts_with(RESULT) {
                let _ = out.write_all(&self.pending);
                self.pending.clear();
                self.line_shown = true;
            }
        }
        let _ = out.flush();
    }

    /// The result lines, once the host is done.
    pub(crate) fn finish(mut self) -> String {
        let rest = String::from_utf8_lossy(&self.pending).trim().to_owned();
        if rest.starts_with(RESULT) {
            self.results.push_str(&rest);
        }
        self.results
    }
}

/// The command that runs [`open_udp`] for the target, to show the user: this program by its
/// full path, since Ferry's copy is not on `PATH`.
pub fn open_udp_command(target: &SshTarget) -> String {
    let program = std::env::current_exe()
        .map(|exe| exe.display().to_string())
        .unwrap_or_else(|_| "ferry-ssh-worker".to_owned());
    let mut words = vec![program, "open-udp".to_owned()];
    words.extend(target.options.iter().cloned());
    words.push(target.destination.clone());
    words
        .iter()
        .map(|word| {
            if word
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "/._-@:=+,".contains(c))
            {
                word.clone()
            } else if cfg!(windows) {
                format!("\"{word}\"")
            } else {
                remote::quote(word)
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Where the client keeps the hosts UDP did not get through to.
fn hosts_file() -> Result<PathBuf> {
    Ok(home_dir()?.join(".ferry-ssh-worker").join("udp-blocked"))
}

/// What a host is known by here: what `ssh` was given to reach it.
fn host_key(target: &SshTarget) -> String {
    let mut key = target.options.join(" ");
    if !key.is_empty() {
        key.push(' ');
    }
    key.push_str(&target.destination);
    key.replace(['\t', '\n'], " ")
}

/// UDP did not get through to the host, and the user has not been asked about it since.
const BLOCKED: &str = "blocked";
/// UDP did not get through and the user was asked (or ran `open-udp`).
const ASKED: &str = "asked";

fn read_hosts() -> Vec<(String, String)> {
    let Ok(path) = hosts_file() else {
        return Vec::new();
    };
    fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .filter_map(|line| {
            let (state, host) = line.split_once('\t')?;
            Some((state.to_owned(), host.to_owned()))
        })
        .collect()
}

fn update_host(target: &SshTarget, state: Option<&str>) {
    let key = host_key(target);
    let mut hosts = read_hosts();
    let before = hosts.clone();
    hosts.retain(|(_, host)| *host != key);
    if let Some(state) = state {
        hosts.push((state.to_owned(), key));
    }
    if hosts == before {
        return;
    }
    let Ok(path) = hosts_file() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = fs::create_dir_all(dir);
    }
    let contents: String = hosts
        .iter()
        .map(|(state, host)| format!("{state}\t{host}\n"))
        .collect();
    let _ = fs::write(path, contents);
}

fn host_state(target: &SshTarget) -> Option<String> {
    let key = host_key(target);
    read_hosts()
        .into_iter()
        .find(|(_, host)| *host == key)
        .map(|(state, _)| state)
}

/// Notes that UDP did not get through to the host.
pub fn note_blocked(target: &SshTarget) {
    if host_state(target).is_none() {
        update_host(target, Some(BLOCKED));
    }
}

/// Notes that UDP got through to the host, so a later failure is asked about again.
pub fn note_working(target: &SshTarget) {
    if host_state(target).is_some() {
        update_host(target, None);
    }
}

/// Notes that the user was asked about the host's firewall.
pub fn note_asked(target: &SshTarget) {
    update_host(target, Some(ASKED));
}

/// When UDP did not get through to the host last time, asks the user whether to let it
/// through the host's firewall, and does so. Only in a terminal, and only once.
pub fn offer_to_open(target: &SshTarget) {
    if host_state(target).as_deref() != Some(BLOCKED)
        || !io::stdin().is_terminal()
        || !io::stderr().is_terminal()
    {
        return;
    }
    note_asked(target);
    let (first, last) = DEFAULT_PORTS;
    let mut stderr = io::stderr();
    let _ = write!(
        stderr,
        "[ferry-ssh-worker] {} [y/N] ",
        text(
            &format!("UDP did not get through to this host last time, so the session ran over SSH, which lags more on a weak network. Check the host's firewall and let UDP {first}-{last} through? It may ask for your password there."),
            &format!("上次连接这台主机时 UDP 不通，会话改走了 SSH，弱网下会更卡。要检查远程主机的防火墙并放行 UDP {first}-{last} 吗？可能需要输入远程主机上的 sudo 密码。"),
        )
    );
    let _ = stderr.flush();
    let mut answer = String::new();
    if io::stdin().lock().read_line(&mut answer).is_err() {
        return;
    }
    if !matches!(answer.trim(), "y" | "Y" | "yes" | "Yes" | "是") {
        eprintln!(
            "[ferry-ssh-worker] {}",
            text(
                &format!(
                    "Not asking again. To do it later: {}",
                    open_udp_command(target)
                ),
                &format!(
                    "以后不再询问。之后需要时可运行：{}",
                    open_udp_command(target)
                ),
            )
        );
        return;
    }
    match open_udp(target) {
        Ok(outcome) => eprintln!("[ferry-ssh-worker] {}", outcome.describe()),
        Err(error) => eprintln!("[ferry-ssh-worker] {error:#}"),
    }
}

#[cfg(test)]
#[path = "firewall_tests.rs"]
mod tests;
