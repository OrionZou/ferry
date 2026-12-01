//! Catching up after Ctrl-C: output the client has not received yet is skipped rather than
//! sent, as long as it is far behind.
//!
//! Output normally reaches the client byte for byte, so a program that prints a lot fills
//! every buffer between the session and the screen, and Ctrl-C seems to do nothing until all
//! of it has arrived. When the user presses Ctrl-C (or Ctrl-\ or Ctrl-Z) with much of the
//! output still to send, the sender jumps ahead to the latest output instead.
//!
//! The stretch it skips is replaced by the escape sequences in it that change the terminal's
//! state rather than draw: modes such as the alternate screen and bracketed paste, character
//! sets, scroll regions, colours in effect at the end, titles, and the OSC and DCS sequences
//! of shell integration (which Ferry builds its blocks from). The skipped output stays in the
//! session's log, so `ferry-ssh-worker history` still shows it.

use std::collections::VecDeque;
use std::time::Duration;

/// Output this far behind when the user presses Ctrl-C is skipped.
pub const SKIP_THRESHOLD: u64 = 24 << 10;

/// About this much of the latest output is still sent after a skip, starting at a line.
pub const KEPT_TAIL: usize = 2 << 10;

/// How long after Ctrl-C output that falls behind keeps being skipped, while the program
/// winds down.
pub const SKIP_WINDOW: Duration = Duration::from_millis(2000);

/// The most bytes of state-changing sequences a skip keeps.
pub const MAX_REPLACEMENT: usize = 48 << 10;

/// Whether typed input asks a program to stop: Ctrl-C, Ctrl-\ or Ctrl-Z.
pub fn is_interrupt(input: &[u8]) -> bool {
    input.iter().any(|byte| matches!(byte, 0x03 | 0x1c | 0x1a))
}

/// A skip: the output up to `to` is replaced by `replacement`.
#[derive(Debug, PartialEq, Eq)]
pub struct Plan {
    pub to: u64,
    pub replacement: Vec<u8>,
    /// The output after the skip draws on the alternate screen, so the program there should
    /// be made to draw itself again.
    pub alt_screen: bool,
}

/// Plans a skip over `data`, the output from `from` to the end of the log. `alt_screen` is
/// whether the alternate screen is in use at `from`. Returns `None` when `data` is not far
/// enough behind.
pub fn plan(data: &[u8], from: u64, alt_screen: bool) -> Option<Plan> {
    if (data.len() as u64) < SKIP_THRESHOLD {
        return None;
    }
    plan_to_tail(data, from, Scanner::new(from, alt_screen), from)
}

/// Plans a skip for a client whose output from `from` on is partly gone from the log:
/// `evicted` scanned what was dropped, and `data` is what the log has, from `start`. The skip
/// goes to the last lines of `data`, or just to `start` when there is little.
pub fn plan_after_eviction(evicted: &Scanner, from: u64, start: u64, data: &[u8]) -> Plan {
    let mut scanner = evicted.clone();
    scanner.forget_before(from);
    if data.len() > 2 * KEPT_TAIL {
        if let Some(plan) = plan_to_tail(data, start, scanner.clone(), from) {
            return plan;
        }
    }
    let alt_screen = scanner.alt_screen;
    let mut replacement = scanner.replacement_since(from);
    if !alt_screen {
        replacement.extend_from_slice(b"\r\n");
    }
    Plan {
        to: start,
        replacement,
        alt_screen,
    }
}

/// Skips most of `data` (the output from `start`), scanning it with `scanner`, to a line
/// start near its end. The replacement has the state sequences since `since`.
fn plan_to_tail(data: &[u8], start: u64, mut scanner: Scanner, since: u64) -> Option<Plan> {
    let wanted = data.len().saturating_sub(KEPT_TAIL);
    let mut cut = None;
    let mut position = 0;
    while position < data.len() {
        // A line start in the ground state after the wanted point is where the tail begins;
        // without one, any point in the ground state.
        if position >= wanted && scanner.in_ground() {
            let at_line_start = position > 0 && data[position - 1] == b'\n';
            if at_line_start || position >= wanted + KEPT_TAIL / 2 {
                cut = Some(position);
                break;
            }
        }
        scanner.feed(data[position]);
        position += 1;
    }
    let cut = cut?;
    let alt_screen = scanner.alt_screen;
    let mut replacement = scanner.replacement_since(since);
    if !alt_screen {
        // The skipped part left the cursor somewhere in a line; the tail starts a new one.
        replacement.extend_from_slice(b"\r\n");
    }
    Some(Plan {
        to: start + cut as u64,
        replacement,
        alt_screen,
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Ground,
    Escape,
    /// After ESC and an intermediate byte, as in `ESC ( 0`.
    EscapeIntermediate,
    Csi,
    /// An OSC, DCS, APC, PM or SOS string.
    Text,
    /// ESC inside a string: `\` ends it.
    TextEscape,
}

/// Scans output and keeps the sequences that change terminal state, each with the offset
/// where it ended.
#[derive(Clone)]
pub struct Scanner {
    /// The offset of the next byte.
    position: u64,
    state: State,
    /// The sequence being read.
    sequence: Vec<u8>,
    /// Kept sequences, in order, except SGR.
    kept: VecDeque<(u64, Vec<u8>)>,
    kept_len: usize,
    /// SGR sequences since the last one that reset all attributes.
    sgr: VecDeque<(u64, Vec<u8>)>,
    /// The last scroll region and cursor style set.
    scroll_region: Option<(u64, Vec<u8>)>,
    cursor_style: Option<(u64, Vec<u8>)>,
    /// Shift-in and shift-out pick the character set.
    shifted_out: Option<(u64, bool)>,
    alt_screen: bool,
}

impl Scanner {
    /// A scanner of output from `position` on.
    pub fn new(position: u64, alt_screen: bool) -> Self {
        Self {
            position,
            state: State::Ground,
            sequence: Vec::new(),
            kept: VecDeque::new(),
            kept_len: 0,
            sgr: VecDeque::new(),
            scroll_region: None,
            cursor_style: None,
            shifted_out: None,
            alt_screen,
        }
    }

    pub fn alt_screen(&self) -> bool {
        self.alt_screen
    }

    fn in_ground(&self) -> bool {
        self.state == State::Ground
    }

    pub fn feed_all(&mut self, bytes: &[u8]) {
        for &byte in bytes {
            self.feed(byte);
        }
    }

    fn feed(&mut self, byte: u8) {
        self.position += 1;
        match self.state {
            State::Ground => match byte {
                0x1b => self.start(byte),
                0x0e => self.shifted_out = Some((self.position, true)),
                0x0f => self.shifted_out = Some((self.position, false)),
                _ => {}
            },
            State::Escape => {
                self.sequence.push(byte);
                match byte {
                    b'[' => self.state = State::Csi,
                    b']' | b'P' | b'_' | b'^' | b'X' => self.state = State::Text,
                    0x20..=0x2f => self.state = State::EscapeIntermediate,
                    0x18 | 0x1a => self.abort(),
                    0x1b => self.start(byte),
                    _ => self.finish_escape(),
                }
            }
            State::EscapeIntermediate => {
                self.sequence.push(byte);
                match byte {
                    0x20..=0x2f => {}
                    0x1b => self.start(byte),
                    _ => {
                        // Character set designations, such as `ESC ( 0` for line drawing.
                        self.keep_current();
                    }
                }
            }
            State::Csi => match byte {
                0x1b => self.start(byte),
                0x18 | 0x1a => self.abort(),
                0x40..=0x7e => {
                    self.sequence.push(byte);
                    self.finish_csi();
                }
                // C0 controls inside a CSI are carried out by terminals, not part of it.
                0x00..=0x1f => {}
                _ => {
                    self.sequence.push(byte);
                    if self.sequence.len() > 256 {
                        self.abort();
                    }
                }
            },
            State::Text => match byte {
                0x07 => {
                    self.sequence.push(byte);
                    self.keep_current();
                }
                0x1b => self.state = State::TextEscape,
                0x18 | 0x1a => self.abort(),
                _ => {
                    self.sequence.push(byte);
                    if self.sequence.len() > MAX_REPLACEMENT {
                        self.abort();
                    }
                }
            },
            State::TextEscape => {
                if byte == b'\\' {
                    self.sequence.extend_from_slice(b"\x1b\\");
                    self.keep_current();
                } else {
                    // Not a terminator: the string ended unterminated and a new escape began.
                    self.position -= 1;
                    self.start(0x1b);
                    self.feed(byte);
                }
            }
        }
    }

    fn start(&mut self, byte: u8) {
        self.sequence.clear();
        self.sequence.push(byte);
        self.state = State::Escape;
    }

    fn abort(&mut self) {
        self.sequence.clear();
        self.state = State::Ground;
    }

    fn keep_current(&mut self) {
        let sequence = std::mem::take(&mut self.sequence);
        self.state = State::Ground;
        self.keep(sequence);
    }

    fn keep(&mut self, sequence: Vec<u8>) {
        self.kept_len += sequence.len();
        self.kept.push_back((self.position, sequence));
        // Over the limit, the oldest go first.
        while self.kept_len > MAX_REPLACEMENT {
            let Some((_, oldest)) = self.kept.pop_front() else {
                break;
            };
            self.kept_len -= oldest.len();
        }
    }

    fn finish_escape(&mut self) {
        let sequence = std::mem::take(&mut self.sequence);
        self.state = State::Ground;
        match sequence.get(1) {
            // Keypad modes.
            Some(b'=' | b'>') => self.keep(sequence),
            // A full reset forgets everything before it.
            Some(b'c') => {
                self.kept.clear();
                self.kept_len = 0;
                self.sgr.clear();
                self.scroll_region = None;
                self.cursor_style = None;
                self.shifted_out = None;
                self.alt_screen = false;
                self.keep(sequence);
            }
            _ => {}
        }
    }

    fn finish_csi(&mut self) {
        let sequence = std::mem::take(&mut self.sequence);
        self.state = State::Ground;
        let body = &sequence[2..];
        let Some((&last, params)) = body.split_last() else {
            return;
        };
        let first = params.first().copied();
        match (first, last) {
            // DEC private modes: the alternate screen, cursor keys, bracketed paste, mouse.
            (Some(b'?'), b'h' | b'l') => {
                let on = last == b'h';
                for mode in params[1..].split(|byte| *byte == b';') {
                    if matches!(mode, b"1049" | b"1047" | b"47") {
                        self.alt_screen = on;
                    }
                }
                self.keep(sequence);
            }
            // Keyboard protocols: xterm's modifyOtherKeys, kitty's flags.
            (Some(b'>' | b'<' | b'='), _) => self.keep(sequence),
            // ANSI modes, such as insert mode.
            (_, b'h' | b'l') => self.keep(sequence),
            (_, b'm') => {
                let resets_all = params.is_empty()
                    || params == b"0"
                    || params.starts_with(b"0;")
                    || params.starts_with(b";");
                if resets_all {
                    self.sgr.clear();
                }
                self.sgr.push_back((self.position, sequence));
                if self.sgr.len() > 64 {
                    self.sgr.pop_front();
                }
            }
            (_, b'r') => self.scroll_region = Some((self.position, sequence)),
            (_, b'q') if params.ends_with(b" ") => {
                self.cursor_style = Some((self.position, sequence))
            }
            _ => {}
        }
    }

    /// Drops what was kept from before `offset`, except the state that still applies.
    fn forget_before(&mut self, offset: u64) {
        while self.kept.front().is_some_and(|(at, _)| *at <= offset) {
            if let Some((_, sequence)) = self.kept.pop_front() {
                self.kept_len -= sequence.len();
            }
        }
    }

    /// The kept sequences that ended after `offset`, in order: what a terminal that has the
    /// output up to `offset` needs to be in the state the output after it left.
    fn replacement_since(&self, offset: u64) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.kept_len + 64);
        let after = |at: &u64| *at > offset;
        for (at, sequence) in &self.kept {
            if after(at) {
                out.extend_from_slice(sequence);
            }
        }
        for (at, sequence) in [&self.scroll_region, &self.cursor_style]
            .into_iter()
            .flatten()
        {
            if after(at) {
                out.extend_from_slice(sequence);
            }
        }
        // Attributes: the ones in effect, when any changed after `offset`.
        if self.sgr.iter().any(|(at, _)| after(at)) {
            for (_, sequence) in &self.sgr {
                out.extend_from_slice(sequence);
            }
        }
        match self.shifted_out {
            Some((at, true)) if after(&at) => out.push(0x0e),
            Some((at, false)) if after(&at) => out.push(0x0f),
            _ => {}
        }
        out
    }
}

#[cfg(test)]
#[path = "skip_tests.rs"]
mod tests;
