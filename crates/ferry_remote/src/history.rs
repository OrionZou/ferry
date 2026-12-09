//! The earlier output of a session, cleaned up for showing it again as plain text.
//!
//! When a terminal attaches to a session again, the session's earlier output can be printed
//! as an ordinary command's output (`ferry-remote history`). Raw output is not suitable
//! for that: it carries shell integration sequences meant for the terminal that saw it first,
//! the screens of full-screen programs, and the output of earlier history commands.

/// Wraps the output of a history command, so that a later history leaves it out.
pub const BEGIN_MARKER: &[u8] = b"\x1b]7790;ferry-history-begin\x07";
pub const END_MARKER: &[u8] = b"\x1b]7790;ferry-history-end\x07";

/// Lines containing these are the setup and the background commands that Ferry and Warp type
/// into a shell; they are not the user's work.
const SETUP_LINE_MARKERS: [&str; 5] = [
    "WARP_BOOTSTRAPPED",
    "WARP_SESSION_ID",
    "WARP_BOOTSTRAP_VAR",
    // Commands run in the shell behind the scenes, for completions and the like.
    "warp_run_generator_command",
    // The same in PowerShell.
    "Warp-Run-GeneratorCommand",
];

/// Whether a line is the echo of a history command (`ferry-remote history`, perhaps with
/// a quoted path), which is not the user's work either.
fn is_history_command(line: &str) -> bool {
    line.contains("ferry-remote") && line.split_whitespace().any(|word| word == "history")
}

/// Returns `output` with what should not be shown again removed, keeping at most the last
/// `max_bytes` (cut at a line start).
pub fn clean(output: &[u8], max_bytes: usize) -> Vec<u8> {
    let without_history = remove_between(output, BEGIN_MARKER, END_MARKER);
    let without_generators = remove_generator_runs(&without_history);
    let without_screens = remove_alternate_screens(&without_generators);
    let without_queries = remove_terminal_queries(&without_screens);
    let without_prompts = remove_prompts(&without_queries);
    let without_sequences = remove_integration_sequences(&without_prompts);
    let without_setup = remove_setup_lines(&without_sequences);
    let without_markers = remove_all(&without_setup, SETUP_DONE);
    keep_tail(&without_markers, max_bytes)
}

/// The text of output drawn on the screen by position, as a Windows pseudo console draws it,
/// which printed again as it is would be garbled: each part is drawn on a model of a screen
/// of the given size, and their text put together. The shell integration starts each part
/// with a reset of the screen (`OSC 9279`), after which the pseudo console draws from the
/// top again.
pub fn render_drawn(output: &[u8], cols: u16, rows: u16) -> Vec<u8> {
    const RESET: &[u8] = b"\x1b]9279";
    let mut text = String::new();
    let mut rest = output;
    loop {
        let (part, next) = match find(rest, RESET) {
            Some(at) => (&rest[..at], Some(&rest[at + RESET.len()..])),
            None => (rest, None),
        };
        text.push_str(&crate::screen::Screen::render_text(part, cols, rows));
        match next {
            Some(next) => rest = next.strip_prefix(b"\x07").unwrap_or(next),
            None => break,
        }
    }
    text.into_bytes()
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

/// Removes the questions programs asked the terminal (device attributes, `CSI c`, and status
/// reports, `CSI n`), such as the one a Windows pseudo console asks as it starts: a terminal
/// shown them again would answer, and the answer would be typed into the shell.
fn remove_terminal_queries(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    let mut index = 0;
    while index < data.len() {
        if data[index..].starts_with(b"\x1b[") {
            let mut end = index + 2;
            while end < data.len() && (0x30..=0x3f).contains(&data[end]) {
                end += 1;
            }
            if matches!(data.get(end), Some(b'c' | b'n')) {
                index = end + 1;
                continue;
            }
        }
        result.push(data[index]);
        index += 1;
    }
    result
}

/// Removes the background commands Ferry runs in the shell (for completions and the like),
/// from the prompt before each to the prompt after it: the shell integration says when such a
/// command starts (its `Preexec` names it) and the next prompt (`Precmd`) ends it. Line editors
/// may redraw such a long command over several lines, so its lines are not all recognisable.
fn remove_generator_runs(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    // Where the current run, from the end of the last prompt message, starts, and whether it
    // ran background commands and the user's. A run with any of the user's is kept.
    let mut run_start = 0;
    let mut ran_background = false;
    let mut ran_users = false;
    let mut index = 0;
    // One pass over the output: looking for each kind of hook separately from every hook
    // found would scan the rest of the output again for each, which on a full log of
    // a busy session takes minutes.
    let next_hook = |from: usize| {
        (from..data.len()).find(|&at| {
            data[at] == 0x1b
                && (data[at..].starts_with(b"\x1bP$d") || data[at..].starts_with(b"\x1b]9278;d;"))
        })
    };
    while let Some(start) = next_hook(index) {
        let len = string_sequence_len(&data[start..]);
        let end = start + len;
        match hook_of(&data[start..end]) {
            Some((name, command)) if name == "Preexec" => {
                let command = command.trim_start();
                if command.starts_with("warp_run_generator_command")
                    || command
                        .to_ascii_lowercase()
                        .starts_with("warp-run-generatorcommand")
                {
                    ran_background = true;
                } else {
                    ran_users = true;
                }
            }
            Some((name, _)) if name == "Precmd" => {
                if ran_users || !ran_background {
                    result.extend_from_slice(&data[run_start..end]);
                }
                run_start = end;
                ran_background = false;
                ran_users = false;
            }
            _ => {}
        }
        index = end;
    }
    if ran_users || !ran_background {
        result.extend_from_slice(&data[run_start..]);
    }
    result
}

/// The name of the shell integration hook a DCS (or, from PowerShell, OSC) string carries, with the command it names, if
/// any.
fn hook_of(sequence: &[u8]) -> Option<(String, String)> {
    let hex = sequence
        .strip_prefix(b"\x1bP$d")
        .or_else(|| sequence.strip_prefix(b"\x1b]9278;d;"))?;
    let hex = hex
        .strip_suffix(b"\x1b\\")
        .or_else(|| hex.strip_suffix(b"\x07"))
        .unwrap_or(hex);
    let bytes: Option<Vec<u8>> = hex
        .chunks(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).ok()?, 16).ok())
        .collect();
    let value: serde_json::Value = serde_json::from_slice(&bytes?).ok()?;
    let name = value.get("hook")?.as_str()?.to_owned();
    let command = value
        .pointer("/value/command")
        .and_then(|command| command.as_str())
        .unwrap_or_default()
        .to_owned();
    Some((name, command))
}

/// The start of a prompt (`OSC 133 ; A`, or `OSC 133 ; P` for one on the right), as the shell
/// integration marks it, and its end (`OSC 133 ; B`).
const PROMPT_STARTS: [&[u8]; 2] = [b"\x1b]133;A", b"\x1b]133;P"];
const PROMPT_END: &[u8] = b"\x1b]133;B";
/// A prompt longer than this is not taken out.
const MAX_PROMPT_LEN: usize = 4096;

/// Removes the prompts the shell integration marks: a terminal using the integration shows them
/// apart from the output (and zsh's line editor then redraws the command line relative to
/// them), so in plain output they would garble the command lines, and they are not shown for
/// shells whose integration leaves the prompt empty.
fn remove_prompts(data: &[u8]) -> Vec<u8> {
    let mut result = Vec::with_capacity(data.len());
    let mut index = 0;
    while index < data.len() {
        let rest = &data[index..];
        if PROMPT_STARTS.iter().any(|start| rest.starts_with(start)) {
            let window = &rest[..rest.len().min(MAX_PROMPT_LEN)];
            if let Some(end) = find(window, PROMPT_END) {
                index += end + string_sequence_len(&rest[end..]);
                continue;
            }
        }
        result.push(data[index]);
        index += 1;
    }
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
        let is_private_osc = rest.starts_with(b"\x1b]9278;")
            || rest.starts_with(b"\x1b]7790;")
            || rest.starts_with(b"\x1b]133;");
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

/// What a line shows on a terminal: its text without control sequences, where a carriage
/// return, backspace or cursor movement makes later text overwrite earlier text and an erase
/// cuts it, as line editors (zsh's in particular) redraw a line.
fn visible_text(line: &[u8]) -> String {
    // The line's ending is kept as it is.
    let ending_len = if line.ends_with(b"\r\n") {
        2
    } else if line.ends_with(b"\n") {
        1
    } else {
        0
    };
    let (line, ending) = line.split_at(line.len() - ending_len);
    // The cursor goes no further right than the line has bytes: the text it shows still reads
    // the same, and a cursor movement asking for a huge column (which any program's output
    // can) does not have the line padded out to it, which could take all the memory.
    let max_cursor = line.len();
    let mut visible: Vec<u8> = Vec::with_capacity(line.len());
    let mut cursor = 0;
    let mut index = 0;
    while index < line.len() {
        match (line[index], line.get(index + 1)) {
            (0x1b, Some(b'[')) => {
                let params_start = index + 2;
                index = params_start;
                while index < line.len() && !(0x40..=0x7e).contains(&line[index]) {
                    index += 1;
                }
                let params = &line[params_start..index.min(line.len())];
                let count = std::str::from_utf8(params)
                    .ok()
                    .and_then(|params| params.parse::<usize>().ok())
                    .unwrap_or(1)
                    .max(1);
                match line.get(index) {
                    // Erase in line: from the cursor, or all of it.
                    Some(b'K') if params.is_empty() || params == b"0" => visible.truncate(cursor),
                    Some(b'K') if params == b"2" => visible.clear(),
                    Some(b'C') => cursor = cursor.saturating_add(count).min(max_cursor),
                    Some(b'D') => cursor = cursor.saturating_sub(count),
                    Some(b'G') => cursor = (count - 1).min(max_cursor),
                    _ => {}
                }
                index += 1;
            }
            (0x1b, Some(b']')) => index += string_sequence_len(&line[index..]),
            (0x1b, _) => index += 2,
            (b'\r', _) => {
                cursor = 0;
                index += 1;
            }
            (0x08, _) => {
                cursor = cursor.saturating_sub(1);
                index += 1;
            }
            (byte, _) => {
                if cursor < visible.len() {
                    visible[cursor] = byte;
                } else {
                    visible.resize(cursor, b' ');
                    visible.push(byte);
                }
                cursor += 1;
                index += 1;
            }
        }
    }
    visible.extend_from_slice(ending);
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
