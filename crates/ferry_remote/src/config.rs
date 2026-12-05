//! Settings of this host's daemon, from `~/.ferry-remote/config.toml`:
//!
//! ```toml
//! # Sessions this host runs at most.
//! max_sessions = 16
//! # Output each session keeps for clients that attach later, in MB.
//! output_log_mb = 10
//! # A session no client has been attached to for this long is ended (0: never).
//! reclaim_detached_after_hours = 168
//! # Whether clients may move to UDP, and the ports they get.
//! udp = true
//! udp_ports = "60001-61000"
//! # Whether API keys, tokens and passwords are masked in the output kept for clients that
//! # attach later (history, previews, catching up after a disconnection).
//! redact_output = true
//! ```
//!
//! Every key is optional. The daemon reads the file when it starts, so changes apply the next
//! time it starts (it exits a minute after its last session ended). Ferry's settings write
//! the file; it can be edited by hand too. Only this simple form of TOML is understood:
//! `key = value` lines with integers, `true`/`false` and quoted strings, and `#` comments.

use std::path::PathBuf;

use anyhow::Result;
use serde::{Deserialize, Serialize};

pub const FILE_NAME: &str = "config.toml";

pub const DEFAULT_MAX_SESSIONS: usize = 16;
pub const DEFAULT_OUTPUT_LOG_MB: usize = 10;
pub const DEFAULT_RECLAIM_HOURS: u64 = 7 * 24;
pub const DEFAULT_UDP_PORTS: (u16, u16) = (60001, 61000);

const MAX_SESSIONS_RANGE: (usize, usize) = (1, 256);
const OUTPUT_LOG_MB_RANGE: (usize, usize) = (1, 1024);
const MAX_RECLAIM_HOURS: u64 = 24 * 365;

/// The daemon's settings, as read from the file (defaults for what it leaves out).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Config {
    pub max_sessions: usize,
    pub output_log_mb: usize,
    /// 0: sessions are never ended for having no client attached.
    pub reclaim_detached_after_hours: u64,
    pub udp: bool,
    /// The first and last UDP port, inclusive.
    pub udp_ports: (u16, u16),
    /// Whether secrets are masked in the output sessions keep (see [`secret_redact`]).
    /// Missing in what older daemons send, so it defaults to on.
    #[serde(default = "default_redact_output")]
    pub redact_output: bool,
}

fn default_redact_output() -> bool {
    true
}

impl Default for Config {
    fn default() -> Self {
        Self {
            max_sessions: DEFAULT_MAX_SESSIONS,
            output_log_mb: DEFAULT_OUTPUT_LOG_MB,
            reclaim_detached_after_hours: DEFAULT_RECLAIM_HOURS,
            udp: true,
            udp_ports: DEFAULT_UDP_PORTS,
            redact_output: true,
        }
    }
}

impl Config {
    pub fn output_log_bytes(&self) -> usize {
        self.output_log_mb << 20
    }

    /// How long a session may have no client attached before it is ended, if ever.
    /// `FERRY_REMOTE_RECLAIM_AFTER_SECS` (seconds, for tests) takes precedence over the file.
    pub fn reclaim_after(&self) -> Option<std::time::Duration> {
        if let Some(secs) = std::env::var("FERRY_REMOTE_RECLAIM_AFTER_SECS")
            .ok()
            .and_then(|value| value.parse::<u64>().ok())
        {
            return (secs > 0).then(|| std::time::Duration::from_secs(secs));
        }
        (self.reclaim_detached_after_hours > 0)
            .then(|| std::time::Duration::from_secs(self.reclaim_detached_after_hours * 3600))
    }

    /// The UDP ports clients may use, or `None` when UDP is off. `FERRY_REMOTE_UDP_PORTS`
    /// (`60001-61000`, `60001` or `off`) takes precedence over the file.
    pub fn udp_port_range(&self) -> Option<(u16, u16)> {
        if let Ok(value) = std::env::var("FERRY_REMOTE_UDP_PORTS") {
            return parse_ports(&value).unwrap_or(Some(DEFAULT_UDP_PORTS));
        }
        self.udp.then_some(self.udp_ports)
    }

    /// The file's text for these settings.
    pub fn to_toml(&self) -> String {
        format!(
            "# Settings of the ferry-remote daemon on this host. Changes apply the next time the\n\
             # daemon starts, which it does when a client connects after its sessions have ended.\n\
             \n\
             # Sessions this host runs at most.\n\
             max_sessions = {}\n\
             # Output each session keeps for clients that attach later, in MB.\n\
             output_log_mb = {}\n\
             # A session no client has been attached to for this long is ended (0: never).\n\
             reclaim_detached_after_hours = {}\n\
             # Whether clients may move to UDP, and the ports they get.\n\
             udp = {}\n\
             udp_ports = \"{}-{}\"\n\
             # Whether API keys, tokens and passwords are masked in the output kept for\n\
             # clients that attach later.\n\
             redact_output = {}\n",
            self.max_sessions,
            self.output_log_mb,
            self.reclaim_detached_after_hours,
            self.udp,
            self.udp_ports.0,
            self.udp_ports.1,
            self.redact_output,
        )
    }
}

/// `~/.ferry-remote/config.toml`.
pub fn path() -> Result<PathBuf> {
    Ok(crate::daemon::home_dir()?
        .join(".ferry-remote")
        .join(FILE_NAME))
}

/// The settings in the file, with defaults when there is none. What cannot be understood is
/// left at its default and reported in the returned warnings.
pub fn load() -> (Config, Vec<String>) {
    let Ok(path) = path() else {
        return (Config::default(), Vec::new());
    };
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            (Config::default(), Vec::new())
        }
        Err(error) => (
            Config::default(),
            vec![format!("could not read {}: {error}", path.display())],
        ),
    }
}

pub fn parse(text: &str) -> (Config, Vec<String>) {
    let mut config = Config::default();
    let mut warnings = Vec::new();
    for (number, line) in text.lines().enumerate() {
        let line = strip_comment(line).trim();
        if line.is_empty() {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            warnings.push(format!("line {}: expected `key = value`", number + 1));
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        let applied = match key {
            "max_sessions" => int_in(value, MAX_SESSIONS_RANGE)
                .map(|value| config.max_sessions = value)
                .is_some(),
            "output_log_mb" => int_in(value, OUTPUT_LOG_MB_RANGE)
                .map(|value| config.output_log_mb = value)
                .is_some(),
            "reclaim_detached_after_hours" => value
                .parse::<u64>()
                .ok()
                .filter(|hours| *hours <= MAX_RECLAIM_HOURS)
                .map(|hours| config.reclaim_detached_after_hours = hours)
                .is_some(),
            "udp" => match value {
                "true" => {
                    config.udp = true;
                    true
                }
                "false" => {
                    config.udp = false;
                    true
                }
                _ => false,
            },
            "redact_output" => match value {
                "true" => {
                    config.redact_output = true;
                    true
                }
                "false" => {
                    config.redact_output = false;
                    true
                }
                _ => false,
            },
            "udp_ports" => unquote(value)
                .and_then(|value| parse_ports(value).ok())
                .map(|ports| match ports {
                    Some(ports) => config.udp_ports = ports,
                    None => config.udp = false,
                })
                .is_some(),
            _ => {
                warnings.push(format!("line {}: unknown setting `{key}`", number + 1));
                continue;
            }
        };
        if !applied {
            warnings.push(format!(
                "line {}: `{key}` cannot be `{value}`; using the default",
                number + 1
            ));
        }
    }
    (config, warnings)
}

/// `60001-61000`, `60001`, or `off` (`Ok(None)`).
fn parse_ports(value: &str) -> Result<Option<(u16, u16)>, ()> {
    let value = value.trim();
    if value.eq_ignore_ascii_case("off") || value == "0" {
        return Ok(None);
    }
    let (low, high) = value.split_once('-').unwrap_or((value, value));
    match (low.trim().parse::<u16>(), high.trim().parse::<u16>()) {
        (Ok(low), Ok(high)) if low > 0 && low <= high => Ok(Some((low, high))),
        _ => Err(()),
    }
}

fn int_in(value: &str, (low, high): (usize, usize)) -> Option<usize> {
    value
        .parse::<usize>()
        .ok()
        .filter(|value| (low..=high).contains(value))
}

fn unquote(value: &str) -> Option<&str> {
    value
        .strip_prefix('"')
        .and_then(|value| value.strip_suffix('"'))
        .or_else(|| {
            value
                .strip_prefix('\'')
                .and_then(|value| value.strip_suffix('\''))
        })
}

/// The line without a `#` comment (outside quotes).
fn strip_comment(line: &str) -> &str {
    let mut quote = None;
    for (index, c) in line.char_indices() {
        match (c, quote) {
            ('"' | '\'', None) => quote = Some(c),
            (c, Some(open)) if c == open => quote = None,
            ('#', None) => return &line[..index],
            _ => {}
        }
    }
    line
}

#[cfg(test)]
#[path = "config_tests.rs"]
mod tests;
