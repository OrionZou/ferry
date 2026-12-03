//! Sessions whose shell starts with Ferry's shell integration already loaded.
//!
//! Ferry normally sets a remote shell up by typing its integration script into it, which it
//! cannot do while a program runs there, and has to do again on every attach. For a session
//! that a Ferry asks for (see [`crate::protocol::feature::INTEGRATION`]) the daemon instead
//! starts the shell with the script as its startup file, so it is set up from the start, and
//! keeps the integration's messages that a view needs to take the shell over: who the shell
//! is (`InitShell`, `Bootstrapped`), its last prompt (`Precmd`), and the command running, if
//! any (`Preexec`). A Ferry attaching later gets those first ([`Tracker::replay`]), adopts the
//! shell under the daemon's session id, and gets the running command's output so far.
//!
//! The script is Ferry's own (`app/assets/bundled/bootstrap`), put together the way Ferry does.
//! bash, zsh, fish and PowerShell are supported. bash, zsh and fish send their messages as DCS
//! strings; PowerShell sends them as OSC strings, which a Windows pseudo console passes on (it
//! drops DCS strings).

use std::path::{Path, PathBuf};
use std::{fs, io};

const BASH_WRAPPER: &str = include_str!("../../../app/assets/bundled/bootstrap/bash.sh");
const BASH_BODY: &str = include_str!("../../../app/assets/bundled/bootstrap/bash_body.sh");
const ZSH_WRAPPER: &str = include_str!("../../../app/assets/bundled/bootstrap/zsh.sh");
const ZSH_BODY: &str = include_str!("../../../app/assets/bundled/bootstrap/zsh_body.sh");
const FISH_SCRIPT: &str = include_str!("../../../app/assets/bundled/bootstrap/fish.sh");
const POWERSHELL_SCRIPT: &str = include_str!("../../../app/assets/bundled/bootstrap/pwsh.ps1");

/// A shell whose integration the daemon can load at startup.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shell {
    Bash,
    Zsh,
    Fish,
    /// Windows PowerShell or PowerShell 7.
    PowerShell,
}

impl Shell {
    /// The shell at `path`, if its integration can be loaded at startup.
    pub fn of(path: &str) -> Option<Self> {
        // A Windows path, wherever this runs.
        let name = path.rsplit(['/', '\\']).next()?.to_ascii_lowercase();
        match name.strip_suffix(".exe").unwrap_or(&name) {
            "bash" => Some(Self::Bash),
            "zsh" => Some(Self::Zsh),
            "fish" => Some(Self::Fish),
            "powershell" | "pwsh" => Some(Self::PowerShell),
            _ => None,
        }
    }
}

impl Shell {
    /// Whether the daemon loads this shell's integration on this platform: PowerShell's on
    /// Windows, the others elsewhere.
    pub fn is_supported_here(self) -> bool {
        match self {
            Self::Bash | Self::Zsh | Self::Fish => cfg!(unix),
            Self::PowerShell => cfg!(windows),
        }
    }
}

/// Whether `shell` (a path) is one whose integration the daemon can load at startup.
pub fn supports(shell: &str) -> bool {
    Shell::of(shell).is_some()
}

/// Ferry's bash integration, as Ferry sends it: `#include` lines replaced by the file, empty
/// and comment-only lines left out, lines trimmed to at most one leading space.
pub fn bash_script() -> String {
    assemble(BASH_WRAPPER, BASH_BODY)
}

/// Ferry's zsh integration, put together as [`bash_script`] is.
pub fn zsh_script() -> String {
    assemble(ZSH_WRAPPER, ZSH_BODY)
}

/// Ferry's fish integration, put together as [`bash_script`] is.
pub fn fish_script() -> String {
    assemble(FISH_SCRIPT, "")
}

fn assemble(wrapper: &str, body: &str) -> String {
    fn trim(line: &str) -> &str {
        let trimmed = line.trim_start();
        let line = if trimmed.len() < line.len() {
            &line[line.len() - trimmed.len() - 1..]
        } else {
            line
        };
        line.trim_end()
    }
    let body = body.replace("@@USING_CON_PTY_BOOLEAN@@", "false");
    let wrapper = wrapper.replace("@@USING_CON_PTY_BOOLEAN@@", "false");
    let mut lines = Vec::new();
    for line in wrapper.trim_start_matches('\u{feff}').split('\n').map(trim) {
        if line.strip_prefix("#include ").is_some() {
            lines.extend(body.split('\n').map(trim));
        } else {
            lines.push(line);
        }
    }
    let mut script: String = lines
        .into_iter()
        .filter(|line| {
            let line = line.trim_start();
            !(line.is_empty() || line.starts_with('#'))
        })
        .collect::<Vec<_>>()
        .join("\n");
    script.push('\n');
    script
}

/// The environment variable that gives the startup file the session's integration id.
pub const SESSION_ID_ENV: &str = "FERRY_INTEGRATION_SESSION_ID";
/// The environment variable that gives zsh's startup file the `ZDOTDIR` the shell would have had:
/// zsh is pointed at the integration's startup files with `ZDOTDIR`.
pub const ZDOTDIR_ENV: &str = "FERRY_INTEGRATION_ZDOTDIR";

/// The `InitShell` message a POSIX-like shell sends, telling Ferry who it is.
fn posix_init_shell(shell: &str) -> String {
    format!(
        r#"_hostname=$(command -pv hostname >/dev/null 2>&1 && command -p hostname 2>/dev/null || command -p uname -n)
_user=$(command -pv whoami >/dev/null 2>&1 && command -p whoami 2>/dev/null || echo $USER)
_msg=$(printf "{{\"hook\": \"InitShell\", \"value\": {{\"session_id\": $WARP_SESSION_ID, \"shell\": \"{shell}\", \"user\": \"%s\", \"hostname\": \"%s\", \"is_subshell\": true}}}}" "$_user" "$_hostname" | command -p od -An -v -tx1 | command -p tr -d " \n")
printf '\x1b\x50\x24\x64%s\x1b\x5c' "$_msg"
unset _hostname _user _msg
"#
    )
}

/// The startup file of an integrated bash session: it says who the shell is, as Ferry's own
/// setup would, then loads the integration, which also reads the user's startup files as a
/// login shell would.
pub fn bash_rc() -> String {
    let init = r#"HISTCONTROL=ignorespace
HISTIGNORE=" *"
WARP_SESSION_ID=$FERRY_INTEGRATION_SESSION_ID
unset FERRY_INTEGRATION_SESSION_ID
WARP_HONOR_PS1=${WARP_HONOR_PS1:-0}
WARP_IN_MSYS2=false
WARP_USING_WINDOWS_CON_PTY=false
"#;
    format!("{init}{}{}", posix_init_shell("bash"), bash_script())
}

/// zsh's first startup file in the integration's `ZDOTDIR`. zsh reads it in place of the
/// user's; it keeps zsh from reading the system's other startup files, which the integration
/// reads itself, in a login shell's order.
pub fn zsh_env() -> String {
    "unsetopt GLOBAL_RCS\n".to_owned()
}

/// zsh's startup file in the integration's `ZDOTDIR`, read as an interactive shell starts: it
/// gives the shell its own `ZDOTDIR` back, says who the shell is, then loads the integration,
/// which reads the user's startup files.
pub fn zsh_rc() -> String {
    let init = format!(
        r#"if (( ${{+{ZDOTDIR_ENV}}} )); then ZDOTDIR=${ZDOTDIR_ENV}; unset {ZDOTDIR_ENV}; else unset ZDOTDIR; fi
setopt GLOBAL_RCS
setopt hist_ignore_space
WARP_SESSION_ID=$FERRY_INTEGRATION_SESSION_ID
unset FERRY_INTEGRATION_SESSION_ID
WARP_HONOR_PS1=${{WARP_HONOR_PS1:-0}}
WARP_USING_WINDOWS_CON_PTY=false
unsetopt ZLE
"#
    );
    // In Ferry, zsh's line editor is not seen; pasted commands highlighted in it would only
    // show in the session's output, read again by a history or another terminal.
    format!(
        "{init}{}{}zle_highlight+=(paste:none)\n",
        posix_init_shell("zsh"),
        zsh_script()
    )
}

/// The file fish sources once it has read its configuration: it says who the shell is, then
/// loads the integration.
pub fn fish_init() -> String {
    let init = r#"set -g WARP_SESSION_ID $FERRY_INTEGRATION_SESSION_ID
set -e FERRY_INTEGRATION_SESSION_ID
set -q WARP_HONOR_PS1; or set -g WARP_HONOR_PS1 0
set -g WARP_IN_MSYS2 false
set -g WARP_USING_WINDOWS_CON_PTY false
set -g _hostname (command -v hostname >/dev/null 2>&1 && command hostname 2>/dev/null || uname -n)
set -g _user (command -v whoami >/dev/null 2>&1 && command whoami 2>/dev/null || echo $USER)
set -g _msg (printf "{\"hook\": \"InitShell\", \"value\": {\"session_id\": $WARP_SESSION_ID, \"shell\": \"fish\", \"user\": \"%s\", \"hostname\": \"%s\", \"is_subshell\": true}}" "$_user" "$_hostname" | command od -An -v -tx1 | command tr -d " \n")
printf '\x1b\x50\x24\x64%s\x1b\x5c' "$_msg"
set -e _hostname _user _msg
"#;
    // The integration turns private mode on while it runs and then sets `fish_private_mode` back
    // to its earlier value, which leaves it set (to nothing) when it was not, and private mode
    // on: fish would not keep the user's history.
    let end = "if not string length -q -- $fish_private_mode; set -e fish_private_mode; end\n";
    format!("{init}{}{end}", fish_script())
}

/// The file PowerShell runs as it starts: it says who the shell is, then loads the integration,
/// which reads the user's profiles. Written with a byte order mark, without which Windows
/// PowerShell would read it in the system's code page.
pub fn powershell_startup() -> String {
    let init = r#"$global:_warpSessionId = [uint64]$env:FERRY_INTEGRATION_SESSION_ID
Remove-Item -Path Env:FERRY_INTEGRATION_SESSION_ID -ErrorAction Ignore
if (-not $env:WARP_HONOR_PS1) { $env:WARP_HONOR_PS1 = '0' }
& {
    $msg = ConvertTo-Json -Compress -InputObject @{ hook = 'InitShell'; value = @{ session_id = $global:_warpSessionId; shell = 'pwsh'; user = [Environment]::UserName; hostname = [System.Net.Dns]::GetHostName(); is_subshell = $true } }
    $hex = [BitConverter]::ToString([System.Text.Encoding]::UTF8.GetBytes($msg)).Replace('-', '')
    [Console]::Write("$([char]0x1b)]9278;d;$hex$([char]0x07)")
}
"#;
    // The script's attribute and `param()` block may only come first in a file, and are not
    // needed when it is part of another.
    let mut lines = POWERSHELL_SCRIPT.trim_start_matches('\u{feff}').lines();
    let mut body = Vec::new();
    for line in lines.by_ref() {
        let header = line.trim();
        if header.starts_with("[Diagnostics.CodeAnalysis.SuppressMessageAttribute") {
            continue;
        }
        if header != "param()" {
            body.push(line);
        }
        break;
    }
    body.extend(lines);
    // Ferry shows a prompt of its own unless the user asks for theirs. PowerShell's line
    // editor draws the command line where the prompt ends, so the prompt it prints is left
    // empty then, or the command would be shown after the prompt's width of spaces.
    let end = r#"$global:_ferryUserPrompt = $global:_warpOriginalPrompt
$global:_warpOriginalPrompt = { if ("$env:WARP_HONOR_PS1" -eq '1') { & $global:_ferryUserPrompt } else { '' } }
"#;
    format!("\u{feff}{init}{}\n{end}", body.join("\n"))
}

/// Writes the startup files of `shell` into `dir` (once per worker version) and returns the
/// path the shell is started with: the startup file for bash, fish and PowerShell, the
/// `ZDOTDIR` for zsh.
pub fn write_startup(shell: Shell, dir: &Path) -> io::Result<PathBuf> {
    let version = env!("CARGO_PKG_VERSION");
    match shell {
        Shell::Bash => {
            let path = dir.join(format!("integration-bash-{version}.rc"));
            write_if_changed(&path, &bash_rc())?;
            Ok(path)
        }
        Shell::Zsh => {
            let zdotdir = dir.join(format!("integration-zsh-{version}"));
            fs::create_dir_all(&zdotdir)?;
            write_if_changed(&zdotdir.join(".zshenv"), &zsh_env())?;
            write_if_changed(&zdotdir.join(".zshrc"), &zsh_rc())?;
            Ok(zdotdir)
        }
        Shell::Fish => {
            let path = dir.join(format!("integration-fish-{version}.fish"));
            write_if_changed(&path, &fish_init())?;
            Ok(path)
        }
        Shell::PowerShell => {
            let path = dir.join(format!("integration-pwsh-{version}.ps1"));
            write_if_changed(&path, &powershell_startup())?;
            Ok(path)
        }
    }
}

/// Writes `contents` to `path` unless it holds them already, never leaving it half written.
fn write_if_changed(path: &Path, contents: &str) -> io::Result<()> {
    if fs::read_to_string(path).ok().as_deref() == Some(contents) {
        return Ok(());
    }
    let name = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_default();
    let partial = path.with_file_name(format!(".{name}.{}.part", std::process::id()));
    fs::write(&partial, contents)?;
    fs::rename(&partial, path)
}

/// A random, non-zero id for an integrated session, as Ferry makes its own.
pub fn new_session_id() -> u64 {
    loop {
        let mut bytes = [0u8; 8];
        if getrandom::getrandom(&mut bytes).is_err() {
            continue;
        }
        let id = u64::from_le_bytes(bytes) & ((1 << 53) - 1);
        if id != 0 {
            return id;
        }
    }
}

/// How the integration's messages start and end, around hex-encoded JSON: as a DCS string
/// (`ESC P $ d` ... `ESC \`), or as an OSC string (`ESC ] 9278 ; d ;` ... `BEL`).
const HOOK_KINDS: [(&[u8], &[u8]); 2] = [(b"\x1bP$d", b"\x1b\\"), (b"\x1b]9278;d;", b"\x07")];

/// Where the first message in `data` starts, and of which kind (an index into [`HOOK_KINDS`]).
fn find_hook_start(data: &[u8]) -> Option<(usize, usize)> {
    HOOK_KINDS
        .iter()
        .enumerate()
        .filter_map(|(kind, (start, _))| find(data, start).map(|at| (at, kind)))
        .min()
}

/// How many bytes at the end of `data` could be the beginning of a message.
fn possible_hook_start_len(data: &[u8]) -> usize {
    HOOK_KINDS
        .iter()
        .filter_map(|(start, _)| {
            (1..start.len())
                .rev()
                .find(|&n| data.len() >= n && start.starts_with(&data[data.len() - n..]))
        })
        .max()
        .unwrap_or(0)
}
/// A message longer than this is not the integration's.
const MAX_HOOK_LEN: usize = 8 << 20;
/// The marker zsh's integration puts at the end of the prompt (`OSC 133 ; B`).
const PROMPT_END: &[u8] = b"\x1b]133;B\x07";
/// A prompt longer than this is taken to have no marker.
const MAX_PROMPT_LEN: usize = 64 << 10;

/// Follows an integrated session's output for what a view adopting the shell needs.
#[derive(Default)]
pub struct Tracker {
    init_shell: Option<Vec<u8>>,
    bootstrapped: Option<Vec<u8>>,
    command_finished: Option<Vec<u8>>,
    precmd: Option<Vec<u8>>,
    /// Where in the output the running command starts: after the last prompt, so that the
    /// command line the shell echoed (which Ferry shows as the block's command) comes along.
    running_from: Option<u64>,
    /// Where in the output the last prompt's message ends.
    after_precmd: Option<u64>,
    /// The prompt the shell printed after its last prompt message, up to the end-of-prompt
    /// marker once that has come ([`Self::prompt_complete`]). Ferry takes zsh's line editor to
    /// be ready for input only once it sees that marker after the prompt message.
    prompt: Vec<u8>,
    prompt_complete: bool,
    /// A message cut off at the end of the output so far: where it started, its kind, and its
    /// bytes so far.
    partial: Option<(u64, usize, Vec<u8>)>,
    /// The end of what may be the start of a message, cut off within its first bytes.
    tail: Vec<u8>,
}

impl Tracker {
    /// Reads output that starts at offset `offset` of the session's output.
    pub fn observe(&mut self, offset: u64, bytes: &[u8]) {
        self.find_hooks(offset, bytes);
        self.follow_prompt(offset, bytes);
    }

    /// Keeps what the shell printed after its last prompt message until the prompt ends.
    fn follow_prompt(&mut self, offset: u64, bytes: &[u8]) {
        let Some(start) = self.after_precmd else {
            return;
        };
        if self.prompt_complete || self.running_from.is_some() {
            return;
        }
        let from = (start + self.prompt.len() as u64).max(offset);
        let end = offset + bytes.len() as u64;
        if from >= end {
            return;
        }
        // The marker may have been cut off at the end of the previous output.
        let searched = self.prompt.len().saturating_sub(PROMPT_END.len() - 1);
        self.prompt
            .extend_from_slice(&bytes[(from - offset) as usize..]);
        if let Some(found) = find(&self.prompt[searched..], PROMPT_END) {
            self.prompt.truncate(searched + found + PROMPT_END.len());
            self.prompt_complete = true;
        } else if self.prompt.len() > MAX_PROMPT_LEN {
            // Not a prompt with the marker.
            self.prompt_complete = true;
            self.prompt.clear();
        }
    }

    fn find_hooks(&mut self, offset: u64, bytes: &[u8]) {
        let mut position = 0;
        // A message under way continues here.
        if let Some((start, kind, mut data)) = self.partial.take() {
            let end_marker = HOOK_KINDS[kind].1;
            // The end may have been cut off between its bytes.
            let searched = data.len().saturating_sub(end_marker.len() - 1);
            data.extend_from_slice(bytes);
            match find(&data[searched..], end_marker) {
                Some(end) => {
                    let message_len = searched + end + end_marker.len();
                    position = message_len - (data.len() - bytes.len());
                    data.truncate(message_len);
                    self.hook(start, &data);
                }
                None => {
                    if data.len() <= MAX_HOOK_LEN {
                        self.partial = Some((start, kind, data));
                    }
                    return;
                }
            }
        }
        // The start of a message may have been cut off at the end of the previous output.
        let mut joined;
        let (scan, scan_offset) = if self.tail.is_empty() {
            (&bytes[position..], offset + position as u64)
        } else {
            joined = std::mem::take(&mut self.tail);
            let start = offset - joined.len() as u64;
            joined.extend_from_slice(&bytes[position..]);
            (&joined[..], start)
        };
        let mut at = 0;
        while let Some((found, kind)) = find_hook_start(&scan[at..]) {
            let start = at + found;
            let (start_marker, end_marker) = HOOK_KINDS[kind];
            let body = start + start_marker.len();
            match find(&scan[body..], end_marker) {
                Some(end) => {
                    let message_end = body + end + end_marker.len();
                    self.hook(scan_offset + start as u64, &scan[start..message_end]);
                    at = message_end;
                }
                None => {
                    self.partial = Some((scan_offset + start as u64, kind, scan[start..].to_vec()));
                    return;
                }
            }
        }
        // Keep what could be the beginning of a message.
        let rest = &scan[at..];
        self.tail = rest[rest.len() - possible_hook_start_len(rest)..].to_vec();
    }

    fn hook(&mut self, offset: u64, message: &[u8]) {
        let Some(name) = hook_name(message) else {
            return;
        };
        match name.as_str() {
            "InitShell" => self.init_shell = Some(message.to_vec()),
            "Bootstrapped" => self.bootstrapped = Some(message.to_vec()),
            "CommandFinished" => self.command_finished = Some(message.to_vec()),
            "Precmd" => {
                self.precmd = Some(message.to_vec());
                self.running_from = None;
                self.after_precmd = Some(offset + message.len() as u64);
                self.prompt.clear();
                self.prompt_complete = false;
            }
            "Preexec" => self.running_from = Some(self.after_precmd.unwrap_or(offset)),
            _ => {}
        }
    }

    /// What an adopting view gets before the output: the messages of a setup as Ferry would see
    /// it, ending at the last prompt, with the prompt itself when no command runs. Followed by
    /// the output from [`Self::running_from`] when a command runs.
    pub fn replay(&self) -> Option<Vec<u8>> {
        let init_shell = self.init_shell.as_ref()?;
        let bootstrapped = self.bootstrapped.as_ref()?;
        let finished = self.command_finished.as_ref()?;
        let precmd = self.precmd.as_ref()?;
        let mut replay = Vec::new();
        for part in [init_shell, finished, precmd, bootstrapped, finished, precmd] {
            replay.extend_from_slice(part);
        }
        if self.running_from.is_none() && self.prompt_complete {
            replay.extend_from_slice(&self.prompt);
        }
        Some(replay)
    }

    /// Where the running command's output starts, if a command runs.
    pub fn running_from(&self) -> Option<u64> {
        self.running_from
    }
}

/// Takes the integration's messages out of a session's output, for terminals other than Ferry,
/// where they mean nothing. A message cut off at the end of a chunk is held until it ends.
#[derive(Default)]
pub struct Stripper {
    held: Vec<u8>,
}

impl Stripper {
    pub fn strip(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut input = std::mem::take(&mut self.held);
        input.extend_from_slice(bytes);
        let mut output = Vec::with_capacity(input.len());
        let mut at = 0;
        while let Some((found, kind)) = find_hook_start(&input[at..]) {
            let start = at + found;
            output.extend_from_slice(&input[at..start]);
            let (start_marker, end_marker) = HOOK_KINDS[kind];
            let body = start + start_marker.len();
            match find(&input[body..], end_marker) {
                Some(end) => at = body + end + end_marker.len(),
                None => {
                    // The rest of the message comes later; one too long is let through.
                    if input.len() - start <= MAX_HOOK_LEN {
                        self.held = input[start..].to_vec();
                    } else {
                        output.extend_from_slice(&input[start..]);
                    }
                    return output;
                }
            }
        }
        // Hold what could be the start of a message.
        let rest = &input[at..];
        let keep = possible_hook_start_len(rest);
        output.extend_from_slice(&rest[..rest.len() - keep]);
        self.held = rest[rest.len() - keep..].to_vec();
        output
    }
}

/// The `hook` of an integration message, if it is one.
fn hook_name(message: &[u8]) -> Option<String> {
    let hex = HOOK_KINDS
        .iter()
        .find_map(|(start, end)| message.strip_prefix(*start)?.strip_suffix(*end))?;
    let bytes: Option<Vec<u8>> = hex
        .chunks(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(text, 16).ok()
        })
        .collect();
    let value: serde_json::Value = serde_json::from_slice(&bytes?).ok()?;
    value.get("hook")?.as_str().map(str::to_owned)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

#[cfg(test)]
#[path = "integration_tests.rs"]
mod tests;
