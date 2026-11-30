//! The local terminal: raw mode, its size and size changes, and messages to the user.

use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, Ordering};

static WINDOW_CHANGED: AtomicBool = AtomicBool::new(false);

/// Puts stdin's terminal in raw mode until dropped. Does nothing when stdin is not a terminal.
pub struct RawMode {
    saved: Option<libc::termios>,
}

impl RawMode {
    pub fn enter() -> io::Result<Self> {
        // SAFETY: isatty and tcgetattr only read; tcsetattr applies a termios we filled in.
        unsafe {
            if libc::isatty(0) != 1 {
                return Ok(Self { saved: None });
            }
            let mut saved: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(0, &mut saved) != 0 {
                return Err(io::Error::last_os_error());
            }
            let mut raw = saved;
            libc::cfmakeraw(&mut raw);
            if libc::tcsetattr(0, libc::TCSANOW, &raw) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(Self { saved: Some(saved) })
        }
    }
}

impl Drop for RawMode {
    fn drop(&mut self) {
        if let Some(saved) = &self.saved {
            // SAFETY: restores the attributes read in `enter`.
            unsafe {
                libc::tcsetattr(0, libc::TCSANOW, saved);
            }
        }
    }
}

/// The terminal's size as columns and rows, or 80×24 when there is no terminal.
pub fn size() -> (u16, u16) {
    for fd in [1, 0, 2] {
        // SAFETY: TIOCGWINSZ writes a winsize to the pointer.
        unsafe {
            let mut size: libc::winsize = std::mem::zeroed();
            if libc::ioctl(fd, libc::TIOCGWINSZ as _, &mut size) == 0 && size.ws_col > 0 {
                return (size.ws_col, size.ws_row.max(1));
            }
        }
    }
    (80, 24)
}

extern "C" fn on_window_change(_: libc::c_int) {
    WINDOW_CHANGED.store(true, Ordering::SeqCst);
}

/// Starts noticing terminal size changes.
pub fn watch_window_changes() {
    // SAFETY: the handler only stores to an atomic.
    unsafe {
        libc::signal(
            libc::SIGWINCH,
            on_window_change as extern "C" fn(libc::c_int) as libc::sighandler_t,
        );
    }
}

/// Whether the size changed since the last call.
pub fn take_window_change() -> bool {
    WINDOW_CHANGED.swap(false, Ordering::SeqCst)
}

/// Whether messages should be in Chinese.
pub fn is_chinese() -> bool {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|value| !value.is_empty()))
        .is_some_and(|value| value.starts_with("zh"))
}

/// Picks the message for the user's language.
pub fn text<'a>(english: &'a str, chinese: &'a str) -> &'a str {
    if is_chinese() {
        chinese
    } else {
        english
    }
}

/// The state of the link to the remote host, as reported to the terminal.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum LinkState {
    Up,
    Down,
    /// The client is done; the terminal should stop showing a link state.
    Off,
}

/// The private OSC sequence that tells Ferry the link state, so its tab can show it. Other
/// terminals ignore it.
pub fn link_state_sequence(state: LinkState) -> &'static str {
    match state {
        LinkState::Up => "\x1b]6973;link=up\x07",
        LinkState::Down => "\x1b]6973;link=down\x07",
        LinkState::Off => "\x1b]6973;link=off\x07",
    }
}

/// Tells the terminal the state of the link to the remote host.
pub fn report_link_state(state: LinkState) {
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(link_state_sequence(state).as_bytes());
    let _ = stderr.flush();
}

/// Shows a status line in the terminal, dimmed, on a line of its own.
pub fn notice(message: &str) {
    let mut stderr = io::stderr().lock();
    let _ = write!(stderr, "\r\n\x1b[2m[ferry-ssh-worker] {message}\x1b[0m\r\n");
    let _ = stderr.flush();
}

/// Tracks whether output has switched the terminal to the alternate screen, where full-screen
/// programs draw and a status line would get in the way.
#[derive(Default)]
pub struct AltScreenTracker {
    active: bool,
    /// The end of the previous chunk, in case a sequence is split between chunks.
    tail: Vec<u8>,
}

impl AltScreenTracker {
    pub fn is_active(&self) -> bool {
        self.active
    }

    pub fn observe(&mut self, data: &[u8]) {
        let mut text = std::mem::take(&mut self.tail);
        text.extend_from_slice(data);
        for (position, _) in text.iter().enumerate().filter(|(_, byte)| **byte == 0x1b) {
            let rest = &text[position..];
            for mode in [&b"\x1b[?1049"[..], b"\x1b[?1047", b"\x1b[?47"] {
                if let Some(after) = rest.strip_prefix(mode) {
                    match after.first() {
                        Some(b'h') => self.active = true,
                        Some(b'l') => self.active = false,
                        _ => {}
                    }
                }
            }
        }
        let keep = text.len().min(8);
        self.tail = text[text.len() - keep..].to_vec();
    }
}

#[cfg(test)]
#[path = "terminal_tests.rs"]
mod tests;
