//! Turns what a Ferry sharer sends into text for a plain terminal (SwiftTerm), as the share
//! page does for xterm.js (`share-site/render.js` in the backend repository).
//!
//! Ferry shows a session as blocks: the shell integration reports each prompt, command and
//! exit code through private escape sequences, and Ferry draws its own prompt line. A plain
//! terminal would drop those sequences and show no prompt at all (the shell's PS1 is empty
//! while Ferry draws the prompt). [`Renderer`] reads the sequences and writes a prompt line of
//! its own before each command:
//!
//! ```text
//! ~/repo  main          <- directory and git branch, from the Precmd hook
//! $ cargo test          <- the command line as the shell echoed it
//! ...output...
//! ✗ exit 101            <- only when the command failed
//! ```
//!
//! It also follows what a viewer needs to type into the session: which block is the
//! sharer's active one, and whether a command is running in it.

use serde::Deserialize;

use super::stream::{Hook, Piece, Splitter};

/// A block of the scrollback a viewer gets on joining (Ferry's `SerializedBlock`), the parts
/// of it that are shown.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct ScrollbackBlock {
    pub id: Option<String>,
    pub stylized_command: Vec<u8>,
    pub stylized_output: Vec<u8>,
    pub pwd: Option<String>,
    pub git_head: Option<String>,
    pub git_branch_name: Option<String>,
    pub exit_code: Option<i64>,
    pub did_execute: bool,
    pub completed_ts: Option<serde_json::Value>,
    pub is_background: bool,
}

#[derive(Default)]
pub struct Renderer {
    splitter: Splitter,
    home: Option<String>,
    /// Whether the last byte written ended a line, so that a prompt line starts on a new one.
    at_line_start: bool,
    pending_exit: Option<i64>,
    blocks: usize,
    /// The id of the sharer's active block, which a command run on its behalf has to name.
    pub active_block: Option<String>,
    /// A command runs in the sharer's terminal: input goes to it as typed.
    pub running: bool,
}

impl Renderer {
    pub fn new() -> Self {
        Self {
            at_line_start: true,
            ..Default::default()
        }
    }

    /// Text for the scrollback a viewer gets on joining. `init_block_id` is the sharer's
    /// active block when the session started; a block of the scrollback still running is the
    /// active one.
    pub fn scrollback(&mut self, blocks: &[ScrollbackBlock], init_block_id: &str) -> Vec<u8> {
        self.active_block = Some(init_block_id.to_owned());
        let mut out = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            let is_last = index + 1 == blocks.len();
            if is_last && block.completed_ts.is_none() {
                // The active block, with a command running in it.
                if let Some(id) = &block.id {
                    self.active_block = Some(id.clone());
                }
                self.running = block.did_execute || !block.stylized_command.is_empty();
            }
            out.extend(self.scrollback_block(block, is_last && block.completed_ts.is_none()));
        }
        out
    }

    fn scrollback_block(&mut self, block: &ScrollbackBlock, active: bool) -> Vec<u8> {
        if block.is_background {
            return Vec::new();
        }
        let command = String::from_utf8_lossy(&block.stylized_command)
            .trim_end()
            .to_owned();
        let output = String::from_utf8_lossy(&block.stylized_output);
        let output = if active {
            output.into_owned()
        } else {
            output.trim_end().to_owned()
        };
        if command.is_empty() && output.is_empty() {
            return Vec::new();
        }
        let mut text = String::new();
        if self.blocks > 0 {
            text.push_str("\r\n");
        }
        self.blocks += 1;
        text.push_str(&prompt_line(
            block.pwd.as_deref(),
            block
                .git_branch_name
                .as_deref()
                .or(block.git_head.as_deref()),
            self.home.as_deref(),
        ));
        if !command.is_empty() {
            text.push_str("\x1b[2m$\x1b[0m ");
            text.push_str(&crlf(&command));
            text.push_str("\r\n");
        }
        if active {
            // Output still coming: as it is, without a line of ours after it.
            text.push_str(&output);
        } else {
            if !output.is_empty() {
                text.push_str(&crlf(&output));
                text.push_str("\x1b[0m\r\n");
            }
            let code = block.exit_code.unwrap_or(0);
            if block.did_execute && code != 0 {
                text.push_str(&exit_line(code));
            }
        }
        self.at_line_start = text.ends_with('\n') || text.ends_with('\r');
        text.into_bytes()
    }

    /// The sharer started running a command on someone's behalf.
    pub fn command_started(&mut self) {
        self.running = true;
    }

    /// Bytes read off the sharer's terminal; returns what the terminal should show.
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        for piece in self.splitter.feed(bytes) {
            match piece {
                Piece::Plain(bytes) => self.emit(&mut out, &bytes),
                Piece::Hook(hook) => self.on_hook(&mut out, hook),
            }
        }
        out
    }

    fn emit(&mut self, out: &mut Vec<u8>, bytes: &[u8]) {
        if let Some(&last) = bytes.last() {
            out.extend_from_slice(bytes);
            self.at_line_start = last == b'\n' || last == b'\r';
        }
    }

    fn on_hook(&mut self, out: &mut Vec<u8>, hook: Hook) {
        match hook.name.as_str() {
            "Bootstrapped" | "InitShell" => {
                if let Some(home) = hook.field("home_dir") {
                    self.home = Some(home);
                }
            }
            "Preexec" => self.running = true,
            "Precmd" => {
                self.running = false;
                self.flush_exit(out);
                if !self.at_line_start {
                    self.emit(out, b"\r\n");
                }
                if self.blocks > 0 {
                    self.emit(out, b"\r\n");
                }
                self.blocks += 1;
                let branch = hook.field("git_branch").or_else(|| hook.field("git_head"));
                let line = prompt_line(
                    hook.field("pwd").as_deref(),
                    branch.as_deref(),
                    self.home.as_deref(),
                );
                self.emit(out, line.as_bytes());
                self.emit(out, "\x1b[2m$\x1b[0m ".as_bytes());
            }
            "CommandFinished" => {
                self.running = false;
                if let Some(next) = hook.field("next_block_id") {
                    self.active_block = Some(next);
                }
                self.pending_exit = hook
                    .field("exit_code")
                    .and_then(|code| code.trim().parse::<i64>().ok())
                    .filter(|&code| code != 0);
            }
            _ => {}
        }
    }

    fn flush_exit(&mut self, out: &mut Vec<u8>) {
        let Some(code) = self.pending_exit.take() else {
            return;
        };
        if !self.at_line_start {
            self.emit(out, b"\r\n");
        }
        self.emit(out, exit_line(code).as_bytes());
    }
}

/// `/home/me/src` -> `~/src`, given the session's home directory when known.
pub fn shorten_path(path: &str, home: Option<&str>) -> String {
    let mut homes: Vec<String> = home.map(str::to_owned).into_iter().collect();
    for prefix in ["/home/", "/Users/"] {
        if let Some(rest) = path.strip_prefix(prefix) {
            let user = rest.split('/').next().unwrap_or_default();
            if !user.is_empty() {
                homes.push(format!("{prefix}{user}"));
            }
        }
    }
    if path == "/root" || path.starts_with("/root/") {
        homes.push("/root".to_owned());
    }
    for home in homes {
        if path == home {
            return "~".to_owned();
        }
        if let Some(rest) = path.strip_prefix(&format!("{home}/")) {
            return format!("~/{rest}");
        }
    }
    path.to_owned()
}

fn prompt_line(pwd: Option<&str>, branch: Option<&str>, home: Option<&str>) -> String {
    let mut line = format!(
        "\x1b[0m\x1b[36m{}\x1b[0m",
        shorten_path(pwd.unwrap_or_default(), home)
    );
    if let Some(branch) = branch.filter(|branch| !branch.is_empty()) {
        line.push_str(&format!("  \x1b[35m{branch}\x1b[0m"));
    }
    line.push_str("\r\n");
    line
}

fn exit_line(code: i64) -> String {
    format!("\x1b[0m\x1b[31m✗ exit {code}\x1b[0m\r\n")
}

/// `\n` -> `\r\n`, for text stored without carriage returns.
fn crlf(text: &str) -> String {
    text.replace("\r\n", "\n").replace('\n', "\r\n")
}

#[cfg(test)]
#[path = "render_tests.rs"]
mod tests;
