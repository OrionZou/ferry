//! The earlier output of a session, cleaned up for showing it again as plain text.
//!
//! When a terminal attaches to a session again, the session's earlier output can be printed
//! as an ordinary command's output (`ferry-ssh-worker history`). Raw output is not suitable
//! for that: it carries shell integration sequences meant for the terminal that saw it first,
//! the screens of full-screen programs, and the output of earlier history commands.

/// Wraps the output of a history command, so that a later history leaves it out.
pub const BEGIN_MARKER: &[u8] = b"\x1b]7790;ferry-history-begin\x07";
pub const END_MARKER: &[u8] = b"\x1b]7790;ferry-history-end\x07";

/// Lines containing these are the setup and the background commands that Ferry and Warp type
/// into a shell; they are not the user's work.
const SETUP_LINE_MARKERS: [&str; 4] = [
    "WARP_BOOTSTRAPPED",
    "WARP_SESSION_ID",
    "WARP_BOOTSTRAP_VAR",
    // Commands run in the shell behind the scenes, for completions and the like.
    "warp_run_generator_command",
];

/// Whether a line is the echo of a history command (`ferry-ssh-worker history`, perhaps with
/// a quoted path), which is not the user's work either.
fn is_history_command(line: &str) -> bool {
    line.contains("ferry-ssh-worker") && line.split_whitespace().any(|word| word == "history")
}

/// Returns `output` with what should not be shown again removed, keeping at most the last
/// `max_bytes` (cut at a line start).
pub fn clean(output: &[u8], max_bytes: usize) -> Vec<u8> {
    let without_history = remove_between(output, BEGIN_MARKER, END_MARKER);
    let without_screens = remove_alternate_screens(&without_history);
    let without_sequences = remove_integration_sequences(&without_screens);
    let without_setup = remove_setup_lines(&without_sequences);
    let without_markers = remove_all(&without_setup, SETUP_DONE);
    keep_tail(&without_markers, max_bytes)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// Removes every occurrence of `needle`.
fn remove_all(data: &[u8], needle: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    let mut rest = data;
    while let Some(start) = find(rest, needle) {
        result.extend_from_slice(&rest[..start]);
        rest = &rest[start + needle.len()..];
    }
    result.extend_from_slice(rest);
    result
}

/// Removes every `begin ... end` region. An unterminated region runs to the end.
fn remove_between(data: &[u8], begin: &[u8], end: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    let mut rest = data;
    while let Some(start) = find(rest, begin) {
        result.extend_from_slice(&rest[..start]);
        let after_begin = &rest[start + begin.len()..];
        match find(after_begin, end) {
            Some(stop) => rest = &after_begin[stop + end.len()..],
            None => return result,
        }
    }
    result.extend_from_slice(rest);
    result
}

/// Removes what full-screen programs drew on the alternate screen: it is not part of the
/// scrollback and would be garbled when printed as text.
fn remove_alternate_screens(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    let mut index = 0;
    let mut in_alternate = false;
    while index < data.len() {
        if data[index] == 0x1b {
            if let Some((len, enter)) = alternate_screen_switch(&data[index..]) {
                in_alternate = enter;
                index += len;
                continue;
            }
        }
        if !in_alternate {
            result.push(data[index]);
        }
        index += 1;
    }
    result
}

/// Recognises `ESC [ ? 1049 h` and the like. Returns the sequence length and whether it
/// enters the alternate screen.
fn alternate_screen_switch(data: &[u8]) -> Option<(usize, bool)> {
    for mode in [&b"\x1b[?1049"[..], b"\x1b[?1047", b"\x1b[?47"] {
        if let Some(rest) = data.strip_prefix(mode) {
            match rest.first() {
                Some(b'h') => return Some((mode.len() + 1, true)),
                Some(b'l') => return Some((mode.len() + 1, false)),
                _ => {}
            }
        }
    }
    None
}

/// Removes DCS strings (shell integration hooks) and the private OSC strings Warp-based
/// terminals use, which only mean something to the terminal that received them first.
fn remove_integration_sequences(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    let mut index = 0;
    while index < data.len() {
        let rest = &data[index..];
        let is_dcs = rest.starts_with(b"\x1bP");
        let is_private_osc = rest.starts_with(b"\x1b]9278;") || rest.starts_with(b"\x1b]7790;");
        if is_dcs || is_private_osc {
            let len = string_sequence_len(rest);
            if is_dcs && is_bootstrapped_hook(&rest[..len]) {
                result.extend_from_slice(SETUP_DONE);
            }
            index += len;
            continue;
        }
        result.push(data[index]);
        index += 1;
    }
    result
}

/// Stands in for the hook that says the shell setup is complete, on a line of its own, until
/// the setup is removed.
const SETUP_DONE: &[u8] = b"\x01ferry-setup-done\x01\n";

/// Whether a DCS string is the shell integration hook saying that the setup is complete:
/// `ESC P $ d` followed by hex-encoded JSON naming the `Bootstrapped` hook.
fn is_bootstrapped_hook(sequence: &[u8]) -> bool {
    let Some(payload) = sequence.strip_prefix(b"\x1bP$d") else {
        return false;
    };
    let needle: String = "\"Bootstrapped\""
        .bytes()
        .map(|byte| format!("{byte:02x}"))
        .collect();
    find(&payload.to_ascii_lowercase(), needle.as_bytes()).is_some()
}

/// The length of a string sequence starting at `data[0]`, up to and including its
/// terminator (BEL or `ESC \`), or all of `data` if it is unterminated.
fn string_sequence_len(data: &[u8]) -> usize {
    let mut index = 2;
    while index < data.len() {
        match data[index] {
            0x07 => return index + 1,
            0x1b if data.get(index + 1) == Some(&b'\\') => return index + 2,
            _ => index += 1,
        }
    }
    data.len()
}

/// Removes the shell setup that Ferry and Warp type in when they attach, which the shell
/// echoes: from the line that starts it (mentioning `WARP_BOOTSTRAPPED`) to the end of the
/// setup script (the `EOM` of its here-document and the lines evaluating it for bash and zsh,
/// the closing `end` of its block for fish). Lines of the history command are removed too.
fn remove_setup_lines(data: &[u8]) -> Vec<u8> {
    let lines: Vec<&[u8]> = data.split_inclusive(|byte| *byte == b'\n').collect();
    let texts: Vec<String> = lines.iter().map(|line| visible_text(line)).collect();
    let mut result = Vec::with_capacity(data.len());
    let mut index = 0;
    while index < lines.len() {
        let text = &texts[index];
        if text.contains("WARP_BOOTSTRAPPED") {
            index = setup_end(&texts, index) + 1;
            continue;
        }
        let is_setup = SETUP_LINE_MARKERS
            .iter()
            .any(|marker| text.contains(marker));
        if !is_setup && !is_history_command(text) {
            result.extend_from_slice(lines[index]);
        }
        index += 1;
    }
    result
}

/// What a line shows: without control sequences, and only what follows its last carriage
/// return (which the terminal would overwrite).
fn visible_text(line: &[u8]) -> String {
    let mut visible = Vec::with_capacity(line.len());
    let mut index = 0;
    while index < line.len() {
        match (line[index], line.get(index + 1)) {
            (0x1b, Some(b'[')) => {
                index += 2;
                while index < line.len() && !(0x40..=0x7e).contains(&line[index]) {
                    index += 1;
                }
                index += 1;
            }
            (0x1b, Some(b']')) => index += string_sequence_len(&line[index..]),
            (0x1b, _) => index += 2,
            (b'\r', _) if index + 1 < line.len() && line[index + 1] != b'\n' => {
                visible.clear();
                index += 1;
            }
            (byte, _) => {
                visible.push(byte);
                index += 1;
            }
        }
    }
    String::from_utf8_lossy(&visible).into_owned()
}

/// The last line of the setup that starts at line `start`: the end of its script if that
/// follows within the script's length, else just the starting line.
fn setup_end(texts: &[String], start: usize) -> usize {
    const MAX_SETUP_LINES: usize = 3000;
    let marker = String::from_utf8_lossy(&SETUP_DONE[..SETUP_DONE.len() - 1]).into_owned();
    // Everything up to the hook saying the setup is complete, including what the shell's
    // startup files printed meanwhile.
    if let Some(done) = texts
        .iter()
        .enumerate()
        .skip(start + 1)
        .take(MAX_SETUP_LINES)
        .find(|(_, text)| text.contains(&marker))
    {
        return done.0;
    }
    let window = texts
        .iter()
        .enumerate()
        .skip(start + 1)
        .take(MAX_SETUP_LINES);
    for (index, text) in window {
        let trimmed = text.trim();
        let is_heredoc_end = trimmed
            .trim_start_matches(|c: char| c == '>' || c.is_whitespace())
            .trim_start_matches("heredoc>")
            .trim()
            == "EOM";
        let is_fish_end = trimmed.contains("fish_private_mode $saved_fish_private_mode");
        if is_heredoc_end || is_fish_end {
            // bash evaluates the script a few lines after the here-document; fish closes its
            // block on the next line.
            let after = texts
                .iter()
                .enumerate()
                .skip(index + 1)
                .take(4)
                .filter(|(_, text)| {
                    text.contains("unset WARP_BOOTSTRAP_VAR")
                        || text.trim().ends_with("stty sane")
                        || (is_fish_end && text.trim().ends_with("end"))
                })
                .map(|(index, _)| index)
                .next_back();
            return after.unwrap_or(index);
        }
    }
    start
}

fn keep_tail(data: &[u8], max_bytes: usize) -> Vec<u8> {
    if data.len() <= max_bytes {
        return data.to_vec();
    }
    let tail = &data[data.len() - max_bytes..];
    let start = tail
        .iter()
        .position(|byte| *byte == b'\n')
        .map_or(0, |newline| newline + 1);
    tail[start..].to_vec()
}

#[cfg(test)]
#[path = "history_tests.rs"]
mod tests;
