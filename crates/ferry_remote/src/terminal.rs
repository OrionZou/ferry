//! The local terminal: raw mode, its size and size changes, and messages to the user.

use std::io::{self, Write};

pub use platform::{size, take_window_change, watch_window_changes, Input, Output, RawMode};
#[cfg(unix)]
use posix as platform;
#[cfg(windows)]
use win as platform;

#[cfg(unix)]
mod posix {
    use std::fs::File;
    use std::io::{self, Read};
    use std::os::fd::AsFd as _;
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

    /// Where the session's output goes: stdout, unbuffered.
    pub struct Output(File);

    impl Output {
        pub fn stdout() -> io::Result<Self> {
            Ok(Self(File::from(io::stdout().as_fd().try_clone_to_owned()?)))
        }
    }

    impl io::Write for Output {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.0.write(buf)
        }

        fn flush(&mut self) -> io::Result<()> {
            self.0.flush()
        }
    }

    /// What the user types: stdin.
    pub struct Input(io::Stdin);

    impl Input {
        pub fn stdin() -> Self {
            Self(io::stdin())
        }
    }

    impl Read for Input {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }
    }
}

#[cfg(windows)]
mod win {
    use std::fs::File;
    use std::io::{self, Read, Write};
    use std::os::windows::io::AsHandle as _;
    use std::sync::atomic::{AtomicU32, Ordering};

    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::Console::{
        GetConsoleMode, GetConsoleScreenBufferInfo, GetStdHandle, ReadConsoleW, SetConsoleMode,
        WriteConsoleW, CONSOLE_MODE, CONSOLE_SCREEN_BUFFER_INFO, DISABLE_NEWLINE_AUTO_RETURN,
        ENABLE_ECHO_INPUT, ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, ENABLE_PROCESSED_OUTPUT,
        ENABLE_VIRTUAL_TERMINAL_INPUT, ENABLE_VIRTUAL_TERMINAL_PROCESSING, STD_ERROR_HANDLE,
        STD_HANDLE, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
    };

    /// The last size seen, as columns in the high half and rows in the low half.
    static LAST_SIZE: AtomicU32 = AtomicU32::new(0);

    /// A standard handle, when it is a console.
    fn console(which: STD_HANDLE) -> Option<(HANDLE, CONSOLE_MODE)> {
        // SAFETY: GetStdHandle and GetConsoleMode only read.
        unsafe {
            let handle = GetStdHandle(which)
                .ok()
                .filter(|handle| !handle.is_invalid())?;
            let mut mode = CONSOLE_MODE(0);
            GetConsoleMode(handle, &mut mode).ok()?;
            Some((handle, mode))
        }
    }

    /// Puts the console in raw mode with VT sequences in both directions until dropped. Does
    /// nothing when there is no console.
    pub struct RawMode {
        input: Option<(HANDLE, CONSOLE_MODE)>,
        output: Option<(HANDLE, CONSOLE_MODE)>,
    }

    impl RawMode {
        pub fn enter() -> io::Result<Self> {
            let mut saved = Self {
                input: None,
                output: None,
            };
            if let Some((handle, mode)) = console(STD_INPUT_HANDLE) {
                let cooked = ENABLE_LINE_INPUT.0 | ENABLE_ECHO_INPUT.0 | ENABLE_PROCESSED_INPUT.0;
                let raw = CONSOLE_MODE((mode.0 & !cooked) | ENABLE_VIRTUAL_TERMINAL_INPUT.0);
                // SAFETY: sets a mode on a console handle we were given.
                unsafe { SetConsoleMode(handle, raw) }.map_err(io::Error::from)?;
                saved.input = Some((handle, mode));
            }
            if let Some((handle, mode)) = console(STD_OUTPUT_HANDLE) {
                let vt = CONSOLE_MODE(
                    mode.0
                        | ENABLE_PROCESSED_OUTPUT.0
                        | ENABLE_VIRTUAL_TERMINAL_PROCESSING.0
                        | DISABLE_NEWLINE_AUTO_RETURN.0,
                );
                // SAFETY: as above.
                if unsafe { SetConsoleMode(handle, vt) }.is_ok() {
                    saved.output = Some((handle, mode));
                }
            }
            Ok(saved)
        }
    }

    impl Drop for RawMode {
        fn drop(&mut self) {
            for (handle, mode) in [self.input, self.output].into_iter().flatten() {
                // SAFETY: restores the mode read in `enter`.
                let _ = unsafe { SetConsoleMode(handle, mode) };
            }
        }
    }

    /// The console window's size as columns and rows, or 80×24 when there is no console.
    pub fn size() -> (u16, u16) {
        for which in [STD_OUTPUT_HANDLE, STD_ERROR_HANDLE] {
            let Some((handle, _)) = console(which) else {
                continue;
            };
            let mut info = CONSOLE_SCREEN_BUFFER_INFO::default();
            // SAFETY: fills in `info`.
            if unsafe { GetConsoleScreenBufferInfo(handle, &mut info) }.is_ok() {
                let window = info.srWindow;
                let cols = (window.Right - window.Left + 1).max(0) as u16;
                let rows = (window.Bottom - window.Top + 1).max(1) as u16;
                if cols > 0 {
                    return (cols, rows);
                }
            }
        }
        (80, 24)
    }

    fn packed((cols, rows): (u16, u16)) -> u32 {
        (u32::from(cols) << 16) | u32::from(rows)
    }

    /// Starts noticing size changes. Windows has no signal for them, so they are polled.
    pub fn watch_window_changes() {
        LAST_SIZE.store(packed(size()), Ordering::SeqCst);
    }

    /// Whether the size changed since the last call.
    pub fn take_window_change() -> bool {
        let now = packed(size());
        LAST_SIZE.swap(now, Ordering::SeqCst) != now
    }

    /// Where the session's output goes. A console gets it as UTF-16 (so that UTF-8 split
    /// between writes or the console's code page cannot garble it); anything else gets the
    /// bytes unchanged.
    pub struct Output {
        console: Option<HANDLE>,
        file: File,
        /// The start of a UTF-8 sequence that the next write completes.
        pending: Vec<u8>,
    }

    // SAFETY: the console handle is the process's standard output handle, which may be used
    // from any thread; it is only a pointer-sized value that is never freed here.
    unsafe impl Send for Output {}

    impl Output {
        pub fn stdout() -> io::Result<Self> {
            Ok(Self {
                console: console(STD_OUTPUT_HANDLE).map(|(handle, _)| handle),
                file: File::from(io::stdout().as_handle().try_clone_to_owned()?),
                pending: Vec::new(),
            })
        }

        fn write_console(handle: HANDLE, text: &str) -> io::Result<()> {
            let mut units: &[u16] = &text.encode_utf16().collect::<Vec<_>>();
            while !units.is_empty() {
                let mut written = 0u32;
                // SAFETY: writes from a buffer we own.
                unsafe { WriteConsoleW(handle, units, Some(&mut written), None) }
                    .map_err(io::Error::from)?;
                if written == 0 {
                    return Err(io::ErrorKind::WriteZero.into());
                }
                units = &units[(written as usize).min(units.len())..];
            }
            Ok(())
        }
    }

    impl Write for Output {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            let Some(handle) = self.console else {
                return self.file.write(buf);
            };
            self.pending.extend_from_slice(buf);
            let bytes = std::mem::take(&mut self.pending);
            let (text, rest) = match std::str::from_utf8(&bytes) {
                Ok(text) => (text.to_owned(), &[][..]),
                // An incomplete sequence at the end waits for the next write.
                Err(error) if error.error_len().is_none() => {
                    let (valid, rest) = bytes.split_at(error.valid_up_to());
                    (String::from_utf8_lossy(valid).into_owned(), rest)
                }
                Err(_) => (String::from_utf8_lossy(&bytes).into_owned(), &[][..]),
            };
            self.pending = rest.to_vec();
            Self::write_console(handle, &text)?;
            Ok(buf.len())
        }

        fn flush(&mut self) -> io::Result<()> {
            match self.console {
                Some(_) => Ok(()),
                None => self.file.flush(),
            }
        }
    }

    /// What the user types. A console is read as UTF-16 and passed on as UTF-8, with nothing
    /// (such as Ctrl-Z) taken as the end of input; anything else is read as bytes.
    pub struct Input {
        console: Option<HANDLE>,
        stdin: io::Stdin,
        /// Decoded input not yet returned.
        pending: Vec<u8>,
        /// The first half of a surrogate pair that the next read completes.
        high_surrogate: Option<u16>,
    }

    impl Input {
        pub fn stdin() -> Self {
            Self {
                console: console(STD_INPUT_HANDLE).map(|(handle, _)| handle),
                stdin: io::stdin(),
                pending: Vec::new(),
                high_surrogate: None,
            }
        }

        fn fill_from_console(&mut self, handle: HANDLE) -> io::Result<()> {
            let mut units = [0u16; 1024];
            let mut read = 0u32;
            // SAFETY: reads at most `units.len()` UTF-16 units into `units`.
            unsafe {
                ReadConsoleW(
                    handle,
                    units.as_mut_ptr().cast(),
                    units.len() as u32,
                    &mut read,
                    None,
                )
            }
            .map_err(io::Error::from)?;
            let mut units: Vec<u16> = self
                .high_surrogate
                .take()
                .into_iter()
                .chain(units[..read as usize].iter().copied())
                .collect();
            if units
                .last()
                .is_some_and(|unit| (0xD800..0xDC00).contains(unit))
            {
                self.high_surrogate = units.pop();
            }
            let text: String = char::decode_utf16(units)
                .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
                .collect();
            self.pending.extend_from_slice(text.as_bytes());
            Ok(())
        }
    }

    impl Read for Input {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let Some(handle) = self.console else {
                return self.stdin.read(buf);
            };
            while self.pending.is_empty() {
                self.fill_from_console(handle)?;
            }
            let n = buf.len().min(self.pending.len());
            buf[..n].copy_from_slice(&self.pending[..n]);
            self.pending.drain(..n);
            Ok(n)
        }
    }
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

/// Writes the session's output to the terminal in whole characters: the bytes of a UTF-8
/// character cut off at the end of a piece of output wait for the rest of it, which comes
/// with the next piece.
///
/// The client writes sequences and lines of its own between the pieces (the link state, which
/// goes to stderr, notices, predictions). A terminal in the middle of a character takes the
/// next byte for the rest of it and drops it when it is not: the ESC starting a sequence of
/// ours was lost that way, and the rest of the sequence shown as text. Ferry then never saw
/// the link come back after a reconnection replayed output full of Chinese text, and kept
/// showing the connection as lost. A character's first bytes show nothing by themselves, so
/// writing them later, together with the rest, shows the same.
pub struct WholeChars<W: Write> {
    inner: W,
    /// The start of a character, waiting for the rest of it.
    held: Vec<u8>,
}

impl<W: Write> WholeChars<W> {
    pub fn new(inner: W) -> Self {
        Self {
            inner,
            held: Vec::new(),
        }
    }
}

impl<W: Write> Write for WholeChars<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let mut data = Vec::new();
        // The rest of the held character. Anything else is written first and the character
        // keeps waiting; one that never goes on was broken anyway, and is dropped once
        // another one is cut off.
        let continues = !self.held.is_empty() && is_continuation(buf[0]);
        if continues {
            data.append(&mut self.held);
        }
        data.extend_from_slice(buf);
        let whole = data.len() - unfinished_char_len(&data);
        if whole < data.len() {
            self.held = data[whole..].to_vec();
        }
        self.inner.write_all(&data[..whole])?;
        Ok(buf.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

fn is_continuation(byte: u8) -> bool {
    byte & 0xC0 == 0x80
}

/// How many bytes at the end of `bytes` start a UTF-8 character without finishing it.
pub(crate) fn unfinished_char_len(bytes: &[u8]) -> usize {
    // A character takes four bytes at most: its first byte is among the last three.
    for back in 1..=bytes.len().min(3) {
        let byte = bytes[bytes.len() - back];
        if is_continuation(byte) {
            continue;
        }
        let len = match byte {
            0xC2..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF4 => 4,
            _ => return 0,
        };
        return if back < len { back } else { 0 };
    }
    0
}

/// The private OSC sequence that tells Ferry the link state and the session's name, so its tab
/// can show them. Other terminals ignore it. `session` is a validated session name, so it holds
/// no `;` or control characters.
pub fn link_state_sequence(state: LinkState, session: &str) -> String {
    match state {
        LinkState::Up => format!("\x1b]6973;link=up;session={session}\x07"),
        LinkState::Down => format!("\x1b]6973;link=down;session={session}\x07"),
        LinkState::Off => "\x1b]6973;link=off\x07".to_owned(),
    }
}

/// Tells the terminal the state of the link to the remote host of the session `session`.
pub fn report_link_state(state: LinkState, session: &str) {
    let mut stderr = io::stderr().lock();
    let _ = stderr.write_all(link_state_sequence(state, session).as_bytes());
    let _ = stderr.flush();
}

/// Shows a status line in the terminal, dimmed, on a line of its own.
pub fn notice(message: &str) {
    let mut stderr = io::stderr().lock();
    let _ = write!(stderr, "\r\n\x1b[2m[ferry-remote] {message}\x1b[0m\r\n");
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

    /// Sets the state, as when output that was not observed is known to have changed it.
    pub fn set_active(&mut self, active: bool) {
        self.active = active;
        self.tail.clear();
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
