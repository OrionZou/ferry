//! Finds secrets (API keys, tokens, passwords) in terminal output and masks them.
//!
//! Ferry uses the same built-in patterns in three places:
//! - the app, which draws what they match as asterisks ([`BUILTIN`] joins the user's own
//!   patterns there);
//! - ferry-remote's daemon, which masks them in the output it keeps for clients that attach
//!   later ([`Redactor::redact_terminal`]);
//! - session sharing, which masks them before output leaves the sharer's machine.
//!
//! A pattern may put the secret in a group named `s`, as in `TOKEN=(?P<s>...)`: then only that
//! group is masked where captures are available ([`Redactor`]), and the name stays readable.
//! Where only whole matches are found (the app's grid search), the whole match is masked.
//!
//! Masking keeps lengths: each byte of a secret becomes `*`, so offsets into the output stay
//! valid and the terminal's columns do not move.

use regex::bytes::Regex;

/// A built-in pattern with a name for people.
pub struct Pattern {
    pub name: &'static str,
    pub regex: &'static str,
}

/// What masked bytes become.
pub const MASK: u8 = b'*';

/// Secrets found by their shape alone, and secrets found by what stands before them.
///
/// None of them starts a secret at `*`, so masked text is not found again, and none matches
/// IP addresses, phone numbers and the like: Ferry is used to run servers, and hiding those
/// would get in the way.
pub const BUILTIN: &[Pattern] = &[
    Pattern {
        name: "Anthropic / OpenAI style key (sk-…)",
        regex: r"\bsk-[A-Za-z0-9_\-]{20,}",
    },
    Pattern {
        name: "GitHub token",
        regex: r"\b(?:gh[pousr]_[A-Za-z0-9_]{30,}|github_pat_[A-Za-z0-9_]{40,})",
    },
    Pattern {
        name: "GitLab token",
        regex: r"\bglpat-[A-Za-z0-9_\-]{20,}",
    },
    Pattern {
        name: "Slack token",
        regex: r"\b(?:xox[abposr]-[A-Za-z0-9\-]{10,}|xapp-[0-9]+-[A-Za-z0-9_\-]{10,})",
    },
    Pattern {
        name: "AWS access key ID",
        regex: r"\b(?:AKIA|ASIA)[A-Z0-9]{16}\b",
    },
    Pattern {
        name: "Google API key",
        regex: r"\bAIza[0-9A-Za-z_\-]{35}",
    },
    Pattern {
        name: "Stripe key",
        regex: r"\b[rs]k_(?:test|live)_[0-9A-Za-z]{16,}",
    },
    Pattern {
        name: "Hugging Face token",
        regex: r"\bhf_[A-Za-z0-9]{30,}",
    },
    Pattern {
        name: "JSON web token",
        regex: r"\beyJ[A-Za-z0-9_\-]{10,}\.eyJ[A-Za-z0-9_\-]{10,}\.[A-Za-z0-9_\-]{10,}",
    },
    Pattern {
        name: "Password in a URL",
        regex: r#"\b[A-Za-z][A-Za-z0-9+.\-]*://[^\s:/@'"]+:(?P<s>[^\s:/@'"*][^\s/@'"]*)@"#,
    },
    Pattern {
        name: "Authorization header",
        regex: r#"(?i)\bauthorization:\s*(?:bearer|basic|token)\s+(?P<s>[^\s*'"][^\s'"]*)"#,
    },
    // `NAME=value` where the name says it is secret. The value needs a letter, so that
    // `MAX_TOKENS=1024` stays, and cannot start with `$`, so that `TOKEN=$OTHER` stays.
    Pattern {
        name: "Secret variable (…_TOKEN=, …_PASSWORD=, …)",
        regex: r#"\b[A-Z0-9_]*(?:TOKEN|SECRET|PASSWORD|PASSWD|API_?KEY|ACCESS_KEY|PRIVATE_KEY|CREDENTIALS?)[A-Z0-9_]*=(?P<s>"[^"*$\s][^"]*"|'[^'*$\s][^']*'|[^\s"'$*;,&|()<>]*[A-Za-z][^\s"';,&|()<>]*)"#,
    },
    // `"token": "value"` in JSON.
    Pattern {
        name: "Secret JSON field",
        regex: r#"(?i)"[a-z0-9_\-]*(?:token|secret|password|passwd|api_?key|access_?key|private_?key)"\s*:\s*"(?P<s>[^"*\s][^"]*)""#,
    },
];

/// Masks the secrets that [`BUILTIN`] and any extra patterns find.
pub struct Redactor {
    regexes: Vec<Regex>,
}

impl Default for Redactor {
    fn default() -> Self {
        Self::builtin()
    }
}

impl Redactor {
    /// With the built-in patterns.
    pub fn builtin() -> Self {
        Self {
            regexes: BUILTIN
                .iter()
                .map(|pattern| Regex::new(pattern.regex).expect("built-in pattern"))
                .collect(),
        }
    }

    /// With the built-in patterns and `extra` ones. Extra patterns that do not compile are
    /// left out and returned with their error.
    pub fn with_extra<'a>(extra: impl IntoIterator<Item = &'a str>) -> (Self, Vec<String>) {
        let mut redactor = Self::builtin();
        let mut errors = Vec::new();
        for pattern in extra {
            match Regex::new(pattern) {
                Ok(regex) => redactor.regexes.push(regex),
                Err(error) => errors.push(format!("{pattern}: {error}")),
            }
        }
        (redactor, errors)
    }

    /// Masks secrets in plain text in place. Returns how many were masked.
    pub fn redact_text(&self, text: &mut [u8]) -> usize {
        let mut spans = Vec::new();
        self.find(text, &mut spans);
        for &(start, end) in &spans {
            for byte in &mut text[start..end] {
                mask(byte);
            }
        }
        spans.len()
    }

    /// Masks secrets in terminal output in place: escape sequences are skipped when looking,
    /// so a secret drawn in several pieces (as shells do when highlighting pasted text) is
    /// still found, and only the text's own bytes are masked. Returns how many were masked.
    pub fn redact_terminal(&self, output: &mut [u8]) -> usize {
        let (text, positions) = visible_text(output);
        let mut spans = Vec::new();
        self.find(&text, &mut spans);
        for &(start, end) in &spans {
            for &position in &positions[start..end] {
                mask(&mut output[position]);
            }
        }
        spans.len()
    }

    /// Whether `text` holds anything to mask.
    pub fn finds_any(&self, text: &[u8]) -> bool {
        self.regexes.iter().any(|regex| regex.is_match(text))
    }

    fn find(&self, text: &[u8], spans: &mut Vec<(usize, usize)>) {
        for regex in &self.regexes {
            for captures in regex.captures_iter(text) {
                let secret = captures
                    .name("s")
                    .or_else(|| captures.get(0))
                    .expect("a match");
                if secret.start() < secret.end() {
                    spans.push((secret.start(), secret.end()));
                }
            }
        }
    }
}

/// Masks one byte of a secret. Only printable ASCII is masked: the bytes of other
/// characters stay, so the text stays valid UTF-8, and masked bytes stay as they are.
fn mask(byte: &mut u8) {
    if byte.is_ascii_graphic() {
        *byte = MASK;
    }
}

/// The text of terminal output without its escape sequences, and for each of its bytes the
/// position of that byte in the output. Control characters (line breaks, carriage returns,
/// backspaces…) become line breaks, so that nothing is found across them.
fn visible_text(output: &[u8]) -> (Vec<u8>, Vec<usize>) {
    let mut text = Vec::with_capacity(output.len());
    let mut positions = Vec::with_capacity(output.len());
    let mut index = 0;
    while index < output.len() {
        let byte = output[index];
        if byte == 0x1b {
            index += escape_len(&output[index..]);
            continue;
        }
        if byte < 0x20 || byte == 0x7f {
            text.push(b'\n');
        } else {
            text.push(byte);
        }
        positions.push(index);
        index += 1;
    }
    (text, positions)
}

/// The length of the escape sequence `data` starts with (at least 1, at most `data.len()`).
fn escape_len(data: &[u8]) -> usize {
    match data.get(1) {
        // CSI: parameters and intermediates, then a final byte.
        Some(b'[') => data[2..]
            .iter()
            .position(|byte| (0x40..=0x7e).contains(byte))
            .map_or(data.len(), |end| end + 3),
        // OSC, DCS, SOS, PM, APC: up to BEL or ESC \.
        Some(b']' | b'P' | b'X' | b'^' | b'_') => {
            let mut index = 2;
            while index < data.len() {
                match data[index] {
                    0x07 => return index + 1,
                    0x1b if data.get(index + 1) == Some(&b'\\') => return index + 2,
                    0x1b => return index,
                    _ => index += 1,
                }
            }
            data.len()
        }
        // ESC, intermediates, then a final byte (charset selection and the like).
        Some(_) => data[1..]
            .iter()
            .position(|byte| !(0x20..=0x2f).contains(byte))
            .map_or(data.len(), |end| end + 2),
        None => 1,
    }
}

#[cfg(test)]
#[path = "lib_tests.rs"]
mod tests;
