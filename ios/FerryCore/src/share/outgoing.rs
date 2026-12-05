//! The output of a session this iPhone shares, as viewers get it.
//!
//! Viewers see the session as one command running in the sharer's terminal (like a desktop
//! Ferry sharing a tab that runs `ssh`): its output goes to them as it is, without Ferry's
//! shell integration sequences, which would make a desktop viewer take the session for one of
//! its own blocks. Its recent output is kept, so a share started later begins with it.

use super::stream::{Piece, Splitter};

/// How much recent output a share starts with.
pub const KEPT_BYTES: usize = 256 * 1024;

const ALT_SCREEN_ON: [&[u8]; 3] = [b"\x1b[?1049h", b"\x1b[?1047h", b"\x1b[?47h"];
const ALT_SCREEN_OFF: [&[u8]; 3] = [b"\x1b[?1049l", b"\x1b[?1047l", b"\x1b[?47l"];

pub struct OutputLog {
    splitter: Splitter,
    kept: Vec<u8>,
    /// A full-screen program is on the alternate screen.
    alt_screen: bool,
}

impl Default for OutputLog {
    fn default() -> Self {
        Self::new()
    }
}

impl OutputLog {
    pub fn new() -> Self {
        Self {
            splitter: Splitter::default(),
            kept: Vec::new(),
            alt_screen: false,
        }
    }

    /// Takes output of the session; returns it as viewers get it.
    pub fn push(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut plain = Vec::new();
        for piece in self.splitter.feed(bytes) {
            if let Piece::Plain(bytes) = piece {
                plain.extend_from_slice(&bytes);
            }
        }
        if plain.is_empty() {
            return plain;
        }
        self.track_alt_screen(&plain);
        self.kept.extend_from_slice(&plain);
        if self.kept.len() > 2 * KEPT_BYTES {
            let cut = self.kept.len() - KEPT_BYTES;
            self.kept.drain(..cut);
        }
        plain
    }

    fn track_alt_screen(&mut self, bytes: &[u8]) {
        // The last switch in the chunk decides.
        let last = |patterns: &[&[u8]]| {
            patterns
                .iter()
                .filter_map(|pattern| rfind(bytes, pattern))
                .max()
        };
        match (last(&ALT_SCREEN_ON), last(&ALT_SCREEN_OFF)) {
            (Some(on), Some(off)) => self.alt_screen = on > off,
            (Some(_), None) => self.alt_screen = true,
            (None, Some(_)) => self.alt_screen = false,
            (None, None) => {}
        }
    }

    /// The recent output a share starts with: at most [`KEPT_BYTES`], from a line start, and
    /// switched to the alternate screen when a full-screen program is on it.
    pub fn snapshot(&self) -> Vec<u8> {
        let mut start = self.kept.len().saturating_sub(KEPT_BYTES);
        if start > 0 {
            start = match self.kept[start..].iter().position(|&b| b == b'\n') {
                Some(newline) => start + newline + 1,
                None => self.kept.len(),
            };
        }
        let tail = &self.kept[start..];
        let mut out = Vec::with_capacity(tail.len() + 16);
        if self.alt_screen && !ALT_SCREEN_ON.iter().any(|on| rfind(tail, on).is_some()) {
            out.extend_from_slice(b"\x1b[?1049h");
        }
        out.extend_from_slice(tail);
        out
    }
}

fn rfind(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .rposition(|window| window == needle)
}

#[cfg(test)]
#[path = "outgoing_tests.rs"]
mod tests;
