//! Reads OpenSSH client configuration files: which host aliases they name, and where each
//! alias leads.
//!
//! Only what the remote hosts list shows is read: `Host` blocks, `Include`, and the
//! `HostName`, `User` and `Port` options. `ssh` itself still reads the files when connecting, so
//! everything else in them (keys, jump hosts, ...) applies as usual.

use std::fs;
use std::path::{Path, PathBuf};

/// How deeply `Include` may nest, as in OpenSSH.
const MAX_INCLUDE_DEPTH: usize = 16;

/// The file Ferry creates when there is none yet.
pub const FERRY_CONFIG_TEMPLATE: &str = "\
# Ferry remote hosts. The format is the same as ~/.ssh/config.
# Ferry 的远程主机配置，写法和 ~/.ssh/config 一样。
#
# Host my-server
#     HostName 192.168.1.10
#     User me
#     Port 22
#     # Run in each new session when it starts. 每个新会话启动时先执行：
#     RemoteCommand cd ~/repos

# Hosts from your own SSH config are available too. Keep this at the end of the file.
# 下面这段让 ~/.ssh/config 里的主机也能用，请保留在文件末尾。
Host *
    Include ~/.ssh/config
";

/// A host alias named by a `Host` line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct HostAlias {
    pub alias: String,
    /// The file whose `Host` line names it.
    pub source: PathBuf,
}

/// Where an alias leads.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ResolvedHost {
    pub hostname: String,
    /// `None` when the configuration does not say, so `ssh` logs in as the local user.
    pub user: Option<String>,
    pub port: u16,
}

#[derive(Clone, Debug, Default)]
pub struct SshConfig {
    blocks: Vec<Block>,
    hosts: Vec<HostAlias>,
}

#[derive(Clone, Debug)]
struct Block {
    condition: Condition,
    /// Lowercased keyword and its arguments, in file order.
    options: Vec<(String, String)>,
}

#[derive(Clone, Debug)]
enum Condition {
    /// Before the first `Host` or `Match` line: applies to every host.
    Always,
    Host(Vec<String>),
    /// `Match` blocks are not evaluated. They are treated as never matching, which only
    /// affects what the list shows, not how `ssh` connects.
    Match,
}

impl SshConfig {
    /// Reads `path` and the files it includes. A missing or unreadable file reads as empty.
    pub fn load(path: &Path, home: &Path) -> Self {
        let mut config = Self::default();
        config.read_file(path, home, Condition::Always, 0);
        config
    }

    /// Parses configuration text. `source` is recorded as the origin of its aliases.
    pub fn parse(text: &str, source: &Path, home: &Path) -> Self {
        let mut config = Self::default();
        config.read_text(text, source, home, Condition::Always, 0);
        config
    }

    /// The concrete aliases named by `Host` lines, in file order and without duplicates.
    /// Patterns (`*`, `?`) and negations name no particular host and are left out.
    pub fn hosts(&self) -> &[HostAlias] {
        &self.hosts
    }

    /// Where `alias` leads, taking the first value of each option, as `ssh` does.
    pub fn resolve(&self, alias: &str) -> ResolvedHost {
        let mut hostname = None;
        let mut user = None;
        let mut port = None;
        for block in self.blocks.iter().filter(|block| block.applies_to(alias)) {
            for (keyword, value) in &block.options {
                match keyword.as_str() {
                    "hostname" if hostname.is_none() => hostname = Some(value.clone()),
                    "user" if user.is_none() => user = Some(value.clone()),
                    "port" if port.is_none() => port = value.parse().ok(),
                    _ => {}
                }
            }
        }
        ResolvedHost {
            hostname: hostname
                .map(|hostname| hostname.replace("%h", alias))
                .unwrap_or_else(|| alias.to_owned()),
            user,
            port: port.unwrap_or(22),
        }
    }

    fn read_file(&mut self, path: &Path, home: &Path, condition: Condition, depth: usize) {
        match fs::read_to_string(path) {
            Ok(text) => self.read_text(&text, path, home, condition, depth),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => log::warn!("Could not read SSH config {}: {error}", path.display()),
        }
    }

    fn read_text(
        &mut self,
        text: &str,
        source: &Path,
        home: &Path,
        mut condition: Condition,
        depth: usize,
    ) {
        self.blocks.push(Block {
            condition: condition.clone(),
            options: Vec::new(),
        });
        for line in text.lines() {
            let Some((keyword, args)) = split_line(line) else {
                continue;
            };
            match keyword.as_str() {
                "host" => {
                    let patterns: Vec<String> = args.iter().map(|arg| arg.to_lowercase()).collect();
                    for arg in &args {
                        let is_concrete =
                            !arg.starts_with('!') && !arg.contains(['*', '?']) && !arg.is_empty();
                        if is_concrete && !self.hosts.iter().any(|host| host.alias == *arg) {
                            self.hosts.push(HostAlias {
                                alias: arg.clone(),
                                source: source.to_owned(),
                            });
                        }
                    }
                    condition = Condition::Host(patterns);
                    self.blocks.push(Block {
                        condition: condition.clone(),
                        options: Vec::new(),
                    });
                }
                "match" => {
                    condition = Condition::Match;
                    self.blocks.push(Block {
                        condition: Condition::Match,
                        options: Vec::new(),
                    });
                }
                "include" => {
                    if depth >= MAX_INCLUDE_DEPTH {
                        log::warn!(
                            "SSH config includes nest too deeply at {}",
                            source.display()
                        );
                        continue;
                    }
                    for pattern in &args {
                        for path in expand_include(pattern, home) {
                            self.read_file(&path, home, condition.clone(), depth + 1);
                        }
                    }
                    // Options after the include belong to the block it appeared in.
                    self.blocks.push(Block {
                        condition: condition.clone(),
                        options: Vec::new(),
                    });
                }
                _ => {
                    if let (Some(block), Some(value)) = (self.blocks.last_mut(), args.first()) {
                        block.options.push((keyword, value.clone()));
                    }
                }
            }
        }
    }
}

impl Block {
    fn applies_to(&self, alias: &str) -> bool {
        match &self.condition {
            Condition::Always => true,
            Condition::Match => false,
            Condition::Host(patterns) => host_patterns_match(patterns, alias),
        }
    }
}

/// Whether a `Host` line's patterns select `alias`: some pattern matches it and no negated one
/// does.
fn host_patterns_match(patterns: &[String], alias: &str) -> bool {
    let alias = alias.to_lowercase();
    let mut matched = false;
    for pattern in patterns {
        if let Some(negated) = pattern.strip_prefix('!') {
            if wildcard_match(negated, &alias) {
                return false;
            }
        } else if wildcard_match(pattern, &alias) {
            matched = true;
        }
    }
    matched
}

/// Matches `text` against a pattern where `*` stands for any run of characters and `?` for any
/// one character.
pub(crate) fn wildcard_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut p, mut t) = (0, 0);
    let mut backtrack = None;
    while t < text.len() {
        if p < pattern.len() && (pattern[p] == '?' || pattern[p] == text[t]) {
            p += 1;
            t += 1;
        } else if p < pattern.len() && pattern[p] == '*' {
            backtrack = Some((p, t));
            p += 1;
        } else if let Some((star, matched_until)) = backtrack {
            p = star + 1;
            t = matched_until + 1;
            backtrack = Some((star, matched_until + 1));
        } else {
            return false;
        }
    }
    pattern[p..].iter().all(|c| *c == '*')
}

/// Splits a line into its lowercased keyword and its arguments. Returns `None` for blank
/// lines and comments.
fn split_line(line: &str) -> Option<(String, Vec<String>)> {
    let line = line.trim();
    if line.is_empty() || line.starts_with('#') {
        return None;
    }
    let keyword_end = line
        .find(|c: char| c.is_whitespace() || c == '=')
        .unwrap_or(line.len());
    let keyword = line[..keyword_end].to_lowercase();
    let rest = line[keyword_end..].trim_start();
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    Some((keyword, split_args(rest)))
}

/// Splits arguments on whitespace, keeping double-quoted runs together.
fn split_args(text: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut current = String::new();
    let mut in_quotes = false;
    let mut has_arg = false;
    for c in text.chars() {
        match c {
            '"' => {
                in_quotes = !in_quotes;
                has_arg = true;
            }
            c if c.is_whitespace() && !in_quotes => {
                if has_arg {
                    args.push(std::mem::take(&mut current));
                    has_arg = false;
                }
            }
            c => {
                current.push(c);
                has_arg = true;
            }
        }
    }
    if has_arg {
        args.push(current);
    }
    args
}

/// The files an `Include` argument names. Relative paths are relative to `~/.ssh`, as for a
/// user's configuration. Wildcards are supported in the last path component.
fn expand_include(pattern: &str, home: &Path) -> Vec<PathBuf> {
    let path = expand_tilde(pattern, home);
    let path = if path.is_absolute() {
        path
    } else {
        home.join(".ssh").join(path)
    };
    let Some(file_pattern) = path.file_name().and_then(|name| name.to_str()) else {
        return vec![path];
    };
    if !file_pattern.contains(['*', '?']) {
        return vec![path];
    }
    let Some(dir) = path.parent() else {
        return Vec::new();
    };
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .filter(|entry| {
            entry
                .file_name()
                .to_str()
                .is_some_and(|name| wildcard_match(file_pattern, name))
        })
        .map(|entry| entry.path())
        .filter(|path| path.is_file())
        .collect();
    paths.sort();
    paths
}

pub(crate) fn expand_tilde(path: &str, home: &Path) -> PathBuf {
    if path == "~" {
        home.to_owned()
    } else if let Some(rest) = path.strip_prefix("~/") {
        home.join(rest)
    } else {
        PathBuf::from(path)
    }
}

/// Creates Ferry's configuration file from [`FERRY_CONFIG_TEMPLATE`] if it does not exist.
pub fn ensure_file(path: &Path) -> std::io::Result<()> {
    if path.exists() {
        return Ok(());
    }
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    fs::write(path, FERRY_CONFIG_TEMPLATE)
}

#[cfg(test)]
#[path = "ssh_config_tests.rs"]
mod tests;
