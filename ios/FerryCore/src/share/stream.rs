//! Reading the private escape sequences in a stream of terminal output.
//!
//! Ferry's shell integration reports prompts, commands and exit codes through escape
//! sequences a plain terminal does not know: DCS strings starting with `$` (a hex-encoded JSON
//! hook) and private OSC numbers (hooks as key/value pairs, and messages of ferry-remote and
//! of commands Ferry runs in the background). [`Splitter`] separates them from what a terminal
//! should show, across chunk boundaries.

use std::collections::BTreeMap;

use serde_json::Value;

const ESC: u8 = 0x1b;
const BEL: u8 = 0x07;

/// OSC numbers that only Ferry understands:
/// - 9277: output of commands Ferry runs in the background (completions, git status...)
/// - 9278: shell hooks as key/value pairs
/// - 9279: reset grid (Windows ConPTY)
/// - 6973: ferry-remote's link state and session adoption
/// - 6974: ferry-remote's pasted-file requests
/// - 7790: markers around the output of `ferry-remote history`
const PRIVATE_OSC: [&str; 6] = ["9277", "9278", "9279", "6973", "6974", "7790"];

/// Longest private sequence kept while waiting for its end. A sequence that grows past this is
/// not one of ours (or is broken) and is passed on as it is.
const MAX_SEQUENCE: usize = 4 * 1024 * 1024;

/// A shell integration message.
#[derive(Clone, Debug, PartialEq)]
pub struct Hook {
    pub name: String,
    pub value: Value,
}

impl Hook {
    /// A field of the hook's value, as text.
    pub fn field(&self, key: &str) -> Option<String> {
        match self.value.get(key)? {
            Value::String(text) => Some(text.clone()),
            Value::Null => None,
            other => Some(other.to_string()),
        }
    }
}

/// A piece of the stream.
#[derive(Debug, PartialEq)]
pub enum Piece {
    /// Output for the terminal.
    Plain(Vec<u8>),
    Hook(Hook),
}

/// Splits terminal output into what a terminal shows and Ferry's hooks; drops the other
/// private sequences.
#[derive(Default)]
pub struct Splitter {
    /// The start of a sequence that has not ended yet.
    carry: Vec<u8>,
    /// A hook being put together from key/value OSCs.
    key_values: Option<(String, BTreeMap<String, Value>)>,
}

impl Splitter {
    pub fn feed(&mut self, bytes: &[u8]) -> Vec<Piece> {
        let joined;
        let bytes = if self.carry.is_empty() {
            bytes
        } else {
            let mut carry = std::mem::take(&mut self.carry);
            carry.extend_from_slice(bytes);
            joined = carry;
            &joined[..]
        };
        let mut pieces = Vec::new();
        let mut plain_start = 0;
        let mut i = 0;
        while i < bytes.len() {
            if bytes[i] != ESC {
                i += 1;
                continue;
            }
            let Some(&next) = bytes.get(i + 1) else {
                // An escape at the very end: wait for what follows.
                push_plain(&mut pieces, &bytes[plain_start..i]);
                self.carry = bytes[i..].to_vec();
                return pieces;
            };
            if next != b'P' && next != b']' {
                i += 2;
                continue;
            }
            let Some((body_end, after)) = find_string_end(bytes, i + 2) else {
                if bytes.len() - i > MAX_SEQUENCE {
                    i += 2;
                    continue;
                }
                push_plain(&mut pieces, &bytes[plain_start..i]);
                self.carry = bytes[i..].to_vec();
                return pieces;
            };
            let body = &bytes[i + 2..body_end];
            let private = if next == b'P' {
                body.first() == Some(&b'$')
            } else {
                let number_end = body.iter().position(|&b| b == b';').unwrap_or(body.len());
                PRIVATE_OSC
                    .iter()
                    .any(|number| number.as_bytes() == &body[..number_end])
            };
            if private {
                push_plain(&mut pieces, &bytes[plain_start..i]);
                let hook = if next == b'P' {
                    dcs_hook(&body[1..])
                } else {
                    self.osc(body)
                };
                if let Some(hook) = hook {
                    pieces.push(Piece::Hook(hook));
                }
                plain_start = after;
            }
            i = after;
        }
        push_plain(&mut pieces, &bytes[plain_start..]);
        pieces
    }

    /// `9278;k;A;<hook>`, `9278;k;B;<key>;<value>`, `9278;k;C`, or `9278;d;<hex JSON>`.
    fn osc(&mut self, body: &[u8]) -> Option<Hook> {
        let text = String::from_utf8_lossy(body);
        let rest = text.strip_prefix("9278;")?;
        if let Some(name) = rest.strip_prefix("k;A;") {
            self.key_values = Some((name.to_owned(), BTreeMap::new()));
        } else if let Some(pair) = rest.strip_prefix("k;B;") {
            if let (Some((_, values)), Some((key, value))) =
                (self.key_values.as_mut(), pair.split_once(';'))
            {
                values.insert(key.to_owned(), Value::String(value.to_owned()));
            }
        } else if rest == "k;C" {
            let (name, values) = self.key_values.take()?;
            return Some(Hook {
                name,
                value: Value::Object(values.into_iter().collect()),
            });
        } else if let Some(hex) = rest.strip_prefix("d;") {
            return json_hook(hex.as_bytes());
        }
        None
    }
}

fn push_plain(pieces: &mut Vec<Piece>, bytes: &[u8]) {
    if bytes.is_empty() {
        return;
    }
    if let Some(Piece::Plain(last)) = pieces.last_mut() {
        last.extend_from_slice(bytes);
    } else {
        pieces.push(Piece::Plain(bytes.to_vec()));
    }
}

/// `ESC P $ <marker> <hex JSON> ESC \`, of which `body` is what follows the `$`.
fn dcs_hook(body: &[u8]) -> Option<Hook> {
    match body.first()? {
        b'd' | b'f' => json_hook(&body[1..]),
        _ => None,
    }
}

fn json_hook(hex: &[u8]) -> Option<Hook> {
    let bytes = hex_decode(hex)?;
    let message: Value = serde_json::from_slice(&bytes).ok()?;
    let name = message.get("hook")?.as_str()?.to_owned();
    let value = message.get("value").cloned().unwrap_or(Value::Null);
    Some(Hook { name, value })
}

fn hex_decode(hex: &[u8]) -> Option<Vec<u8>> {
    if !hex.len().is_multiple_of(2) {
        return None;
    }
    hex.chunks(2)
        .map(|pair| {
            let text = std::str::from_utf8(pair).ok()?;
            u8::from_str_radix(text, 16).ok()
        })
        .collect()
}

/// Finds the end of a DCS or OSC string whose body starts at `from`: BEL or `ESC \` (not the
/// C1 ST, a byte UTF-8 text is full of). Returns where its body ends and the index after it,
/// or `None` if it has not ended yet.
fn find_string_end(bytes: &[u8], from: usize) -> Option<(usize, usize)> {
    let mut i = from;
    while i < bytes.len() {
        match bytes[i] {
            BEL => return Some((i, i + 1)),
            ESC => {
                let next = *bytes.get(i + 1)?;
                if next == b'\\' {
                    return Some((i, i + 2));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

#[cfg(test)]
#[path = "stream_tests.rs"]
mod tests;
