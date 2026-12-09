//! Quick commands: short commands that stand for longer ones, which may differ by host.
//!
//! Each row maps a short command on a host to a full command. Typing the short command (with
//! any arguments after it) in a terminal on that host runs the full command instead (with the
//! same arguments after it). The host is [`LOCAL_HOST`] for the machine Ferry runs on, an SSH
//! name from the remote hosts list, or [`ANY_HOST`] for every host without a row of its own.

use std::collections::HashMap;
use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

/// The host name rows use for the machine Ferry runs on.
pub const LOCAL_HOST: &str = "Host";

/// The host name rows use for every host that has no row of its own for the command.
pub const ANY_HOST: &str = "*";

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickCommand {
    /// What is typed, a single word.
    pub name: String,
    /// [`LOCAL_HOST`], an SSH name, or [`ANY_HOST`].
    pub host: String,
    /// What runs instead.
    pub command: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QuickCommands {
    #[serde(default, rename = "quick_command")]
    pub rows: Vec<QuickCommand>,
}

/// Where a terminal's shell runs, to pick the rows for it.
pub struct ShellHost<'a> {
    /// The host name the shell reported.
    pub hostname: &'a str,
    /// The host name of the machine Ferry runs on.
    pub local_hostname: &'a str,
    /// Known host names of SSH names, as found when checking the remote hosts.
    pub hostnames_by_ssh_name: &'a HashMap<String, String>,
}

impl ShellHost<'_> {
    /// Whether a row's host means this shell's host.
    fn is(&self, host: &str) -> bool {
        let host = host.trim();
        let hostname = self.hostname.trim();
        if host.eq_ignore_ascii_case(LOCAL_HOST) {
            return same_host(hostname, self.local_hostname);
        }
        same_host(host, hostname)
            || self
                .hostnames_by_ssh_name
                .get(host)
                .is_some_and(|known| same_host(known, hostname))
    }
}

/// Host names compared without case and without a `.local` suffix (macOS adds one).
pub fn same_host(a: &str, b: &str) -> bool {
    let strip = |name: &str| {
        let name = name.trim();
        name.strip_suffix(".local").unwrap_or(name).to_lowercase()
    };
    !a.trim().is_empty() && strip(a) == strip(b)
}

impl QuickCommands {
    /// Reads the rows from a TOML file. A missing file has no rows.
    pub fn load(path: &Path) -> Result<Self, String> {
        match fs::read_to_string(path) {
            Ok(text) => toml::from_str(&text).map_err(|error| error.to_string()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.to_string()),
        }
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(dir) = path.parent() {
            fs::create_dir_all(dir)?;
        }
        let text = toml::to_string(self).map_err(std::io::Error::other)?;
        let header = "# Ferry quick commands: typing `name` (and any arguments) on `host` runs\n\
                      # `command` (and the same arguments). host is \"Host\" for this machine, an\n\
                      # SSH name, or \"*\" for every other host.\n\n";
        let temporary = path.with_extension("toml.tmp");
        fs::write(&temporary, format!("{header}{text}"))?;
        fs::rename(&temporary, path)
    }

    /// The full command for `input` typed in a shell on `host`, if its first word is a quick
    /// command defined for that host. Arguments after the first word are kept.
    pub fn expand(&self, input: &str, host: &ShellHost<'_>) -> Option<String> {
        let trimmed = input.trim_start();
        let name_end = trimmed.find(char::is_whitespace).unwrap_or(trimmed.len());
        let (name, arguments) = trimmed.split_at(name_end);
        if name.is_empty() {
            return None;
        }
        let rows = || {
            self.rows
                .iter()
                .filter(move |row| row.name.trim() == name && !row.command.trim().is_empty())
        };
        let row = rows()
            .find(|row| row.host.trim() != ANY_HOST && host.is(&row.host))
            .or_else(|| rows().find(|row| row.host.trim() == ANY_HOST))?;
        Some(format!("{}{}", row.command.trim(), arguments.trim_end()))
    }
}

#[cfg(test)]
#[path = "quick_commands_tests.rs"]
mod tests;
