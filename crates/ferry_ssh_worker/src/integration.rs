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
//! Only bash is supported so far.

use std::path::{Path, PathBuf};
use std::{fs, io};

const BASH_WRAPPER: &str = include_str!("../../../app/assets/bundled/bootstrap/bash.sh");
const BASH_BODY: &str = include_str!("../../../app/assets/bundled/bootstrap/bash_body.sh");

/// Whether `shell` (a path) is one whose integration the daemon can load at startup.
pub fn supports(shell: &str) -> bool {
    Path::new(shell)
        .file_name()
        .is_some_and(|name| name == "bash")
}

/// Ferry's bash integration, as Ferry sends it: `#include` lines replaced by the file, empty
/// and comment-only lines left out, lines trimmed to at most one leading space.
pub fn bash_script() -> String {
    fn trim(line: &str) -> &str {
        let trimmed = line.trim_start();
        let line = if trimmed.len() < line.len() {
            &line[line.len() - trimmed.len() - 1..]
        } else {
            line
        };
        line.trim_end()
    }
    let body = BASH_BODY.replace("@@USING_CON_PTY_BOOLEAN@@", "false");
    let mut lines = Vec::new();
    for line in BASH_WRAPPER
        .trim_start_matches('\u{feff}')
        .split('\n')
        .map(trim)
    {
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
_hostname=$(command -pv hostname >/dev/null 2>&1 && command -p hostname 2>/dev/null || command -p uname -n)
_user=$(command -pv whoami >/dev/null 2>&1 && command -p whoami 2>/dev/null || echo $USER)
_msg=$(printf "{\"hook\": \"InitShell\", \"value\": {\"session_id\": $WARP_SESSION_ID, \"shell\": \"bash\", \"user\": \"%s\", \"hostname\": \"%s\", \"is_subshell\": true}}" "$_user" "$_hostname" | command -p od -An -v -tx1 | command -p tr -d " \n")
printf '\x1b\x50\x24\x64%s\x1b\x5c' "$_msg"
unset _hostname _user _msg
"#;
    format!("{init}{}", bash_script())
}

/// Writes the startup file into `dir` (once per worker version) and returns its path.
pub fn write_bash_rc(dir: &Path) -> io::Result<PathBuf> {
    let path = dir.join(format!("integration-bash-{}.rc", env!("CARGO_PKG_VERSION")));
    let contents = bash_rc();
    if fs::read_to_string(&path).ok().as_deref() != Some(contents.as_str()) {
        let partial = dir.join(format!(".integration-bash.{}.part", std::process::id()));
        fs::write(&partial, &contents)?;
        fs::rename(&partial, &path)?;
    }
    Ok(path)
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

/// The start of the integration's messages: `ESC P $ d`, then hex-encoded JSON, then `ESC \`.
const HOOK_START: &[u8] = b"\x1bP$d";
const HOOK_END: &[u8] = b"\x1b\\";
/// A message longer than this is not the integration's.
const MAX_HOOK_LEN: usize = 8 << 20;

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
    /// A message cut off at the end of the output so far, and where it started.
    partial: Option<(u64, Vec<u8>)>,
    /// The end of what may be the start of a message, cut off between `ESC` and `$ d`.
    tail: Vec<u8>,
}

impl Tracker {
    /// Reads output that starts at offset `offset` of the session's output.
    pub fn observe(&mut self, offset: u64, bytes: &[u8]) {
        let mut position = 0;
        // A message under way continues here.
        if let Some((start, mut data)) = self.partial.take() {
            // The end may have been cut off between its two bytes.
            let searched = data.len().saturating_sub(HOOK_END.len() - 1);
            data.extend_from_slice(bytes);
            match find(&data[searched..], HOOK_END) {
                Some(end) => {
                    let message_len = searched + end + HOOK_END.len();
                    position = message_len - (data.len() - bytes.len());
                    data.truncate(message_len);
                    self.hook(start, &data);
                }
                None => {
                    if data.len() <= MAX_HOOK_LEN {
                        self.partial = Some((start, data));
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
        while let Some(found) = find(&scan[at..], HOOK_START) {
            let start = at + found;
            match find(&scan[start..], HOOK_END) {
                Some(end) => {
                    let message = &scan[start..start + end + HOOK_END.len()];
                    self.hook(scan_offset + start as u64, message);
                    at = start + end + HOOK_END.len();
                }
                None => {
                    self.partial = Some((scan_offset + start as u64, scan[start..].to_vec()));
                    return;
                }
            }
        }
        // Keep what could be the beginning of a message.
        let rest = &scan[at..];
        let keep = (1..HOOK_START.len())
            .rev()
            .find(|&n| rest.len() >= n && HOOK_START.starts_with(&rest[rest.len() - n..]))
            .unwrap_or(0);
        self.tail = rest[rest.len() - keep..].to_vec();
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
            }
            "Preexec" => self.running_from = Some(self.after_precmd.unwrap_or(offset)),
            _ => {}
        }
    }

    /// What an adopting view gets before the output: the messages of a setup as Ferry would see
    /// it, ending at the last prompt. Followed by the output from [`Self::running_from`] when a
    /// command runs.
    pub fn replay(&self) -> Option<Vec<u8>> {
        let init_shell = self.init_shell.as_ref()?;
        let bootstrapped = self.bootstrapped.as_ref()?;
        let finished = self.command_finished.as_ref()?;
        let precmd = self.precmd.as_ref()?;
        let mut replay = Vec::new();
        for part in [init_shell, finished, precmd, bootstrapped, finished, precmd] {
            replay.extend_from_slice(part);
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
        loop {
            let Some(found) = find(&input[at..], HOOK_START) else {
                break;
            };
            let start = at + found;
            output.extend_from_slice(&input[at..start]);
            match find(&input[start..], HOOK_END) {
                Some(end) => at = start + end + HOOK_END.len(),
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
        let keep = (1..HOOK_START.len())
            .rev()
            .find(|&n| rest.len() >= n && HOOK_START.starts_with(&rest[rest.len() - n..]))
            .unwrap_or(0);
        output.extend_from_slice(&rest[..rest.len() - keep]);
        self.held = rest[rest.len() - keep..].to_vec();
        output
    }
}

/// The `hook` of an integration message, if it is one.
fn hook_name(message: &[u8]) -> Option<String> {
    let hex = message.strip_prefix(HOOK_START)?.strip_suffix(HOOK_END)?;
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
