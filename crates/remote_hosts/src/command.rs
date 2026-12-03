//! The commands Ferry runs in a terminal to reach a remote host.

use std::path::Path;

/// Where `ssh` should go.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum Target {
    /// A host alias from the SSH configuration.
    Alias(String),
    /// An address of a discovered device, with the account to log in as.
    Address {
        host: String,
        user: Option<String>,
        port: u16,
    },
}

impl Target {
    /// The `ssh` arguments that select this target, ending with the destination.
    pub fn ssh_args(&self) -> Vec<String> {
        match self {
            Target::Alias(alias) => vec![alias.clone()],
            Target::Address { host, user, port } => {
                let mut args = Vec::new();
                if *port != 22 {
                    args.push("-p".to_owned());
                    args.push(port.to_string());
                }
                args.push(destination(host, user.as_deref()));
                args
            }
        }
    }
}

fn destination(host: &str, user: Option<&str>) -> String {
    match user {
        Some(user) => format!("{user}@{host}"),
        None => host.to_owned(),
    }
}

/// Why a session name cannot be used.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SessionNameError {
    Empty,
    TooLong,
    /// The name contains a character other than letters, digits, `.`, `_` and `-`.
    InvalidCharacter(char),
}

pub const MAX_SESSION_NAME_CHARS: usize = 64;

/// Checks a session name typed by the user and returns it trimmed.
pub fn validate_session_name(name: &str) -> Result<&str, SessionNameError> {
    let name = name.trim();
    if name.is_empty() {
        return Err(SessionNameError::Empty);
    }
    if name.chars().count() > MAX_SESSION_NAME_CHARS {
        return Err(SessionNameError::TooLong);
    }
    if let Some(c) = name
        .chars()
        .find(|c| !(c.is_alphanumeric() || matches!(c, '.' | '_' | '-')))
    {
        return Err(SessionNameError::InvalidCharacter(c));
    }
    Ok(name)
}

/// The `ssh` options that select `target`, for `ferry-remote` (which passes them on).
fn worker_target_args(config_path: &Path, target: &Target) -> Vec<String> {
    let mut args = vec!["-F".to_owned(), local_path(config_path)];
    match target {
        Target::Alias(alias) => args.push(alias.clone()),
        Target::Address { host, user, port } => {
            if *port != 22 {
                args.push("-p".to_owned());
                args.push(port.to_string());
            }
            if let Some(user) = user {
                args.push("-l".to_owned());
                args.push(user.clone());
            }
            args.push(host.clone());
        }
    }
    args
}

/// The arguments for `ferry-remote` that check `target` without asking for anything, and
/// with `install` install (or upgrade) the worker there if it has none (or an older one).
pub fn worker_list_args(config_path: &Path, target: &Target, install: bool) -> Vec<String> {
    let mut args = vec![
        "--list".to_owned(),
        "--json".to_owned(),
        "--batch".to_owned(),
    ];
    if install {
        args.push("--install".to_owned());
    }
    args.extend(worker_target_args(config_path, target));
    args
}

/// The arguments for `ferry-remote` that end the running session `session` on `target`
/// without asking for anything.
pub fn worker_kill_args(config_path: &Path, target: &Target, session: &str) -> Vec<String> {
    let mut args = vec![
        "--kill".to_owned(),
        session.to_owned(),
        "--batch".to_owned(),
    ];
    args.extend(worker_target_args(config_path, target));
    args
}

/// The shell command that attaches to the session `session` on `target` with
/// `ferry-remote`, creating it if it does not exist. `session` must have passed
/// [`validate_session_name`].
/// With `history_bytes`, that much earlier output is replayed when attaching (the worker's
/// default otherwise). Without `udp` the connection stays on SSH. A session that is started
/// runs the host's `RemoteCommand` from the SSH configuration first, such as `cd ~/repos`.
pub fn worker_attach_command(
    worker: &Path,
    config_path: &Path,
    target: &Target,
    session: &str,
    history_bytes: Option<u64>,
    udp: bool,
) -> String {
    let mut args = vec![local_path(worker)];
    if !udp {
        args.push("--no-udp".to_owned());
    }
    if let Some(bytes) = history_bytes {
        args.push("--history".to_owned());
        args.push(bytes.to_string());
    }
    args.extend(worker_target_args(config_path, target));
    args.push(session.to_owned());
    join_quoted(&args, Shell::current())
}

/// The command, run in a remote session, that prints the session's earlier output with the
/// worker at `remote_worker` (a path on the remote host), in PowerShell's syntax when
/// `powershell`. It starts with a space so that shells set to ignore such commands keep it out
/// of their history.
pub fn remote_history_command(remote_worker: &str, powershell: bool) -> String {
    if powershell {
        format!(
            " & {} history --before-attach",
            quote(remote_worker, Shell::PowerShell)
        )
    } else {
        format!(
            " {} history --before-attach",
            quote(remote_worker, Shell::Posix)
        )
    }
}

/// The shell command that logs in to `target` with plain `ssh`, so that the user can confirm
/// the host's key or type a password. It opens a login shell even when the configuration
/// sets a `RemoteCommand` for the host, which is meant for sessions.
pub fn ssh_login_command(config_path: &Path, target: &Target) -> String {
    let mut args = vec![
        "ssh".to_owned(),
        "-o".to_owned(),
        "RemoteCommand=none".to_owned(),
        "-F".to_owned(),
        local_path(config_path),
    ];
    args.extend(target.ssh_args());
    join_quoted(&args, Shell::current())
}

/// The kind of shell a command is written for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Shell {
    /// bash, zsh or fish.
    Posix,
    /// PowerShell, the shell Ferry opens on Windows.
    PowerShell,
}

impl Shell {
    /// The shell that runs the commands Ferry types into a local terminal.
    fn current() -> Self {
        if cfg!(windows) {
            Self::PowerShell
        } else {
            Self::Posix
        }
    }
}

/// `path` as written in a local command. Windows paths get forward slashes, which Windows
/// programs accept and no shell takes as an escape.
fn local_path(path: &Path) -> String {
    let path = path.display().to_string();
    if cfg!(windows) {
        path.replace('\\', "/")
    } else {
        path
    }
}

/// `args` as a command for `shell`: the program, then its arguments, quoted as needed.
fn join_quoted(args: &[String], shell: Shell) -> String {
    args.iter()
        .enumerate()
        .map(|(index, arg)| {
            let quoted = quote(arg, shell);
            // PowerShell takes a quoted first word as a string, not a program to run.
            if index == 0 && shell == Shell::PowerShell && quoted != *arg {
                format!("& {quoted}")
            } else {
                quoted
            }
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// Quotes `arg` for `shell` when it needs it: single quotes, with embedded single quotes
/// written as `'\''` for bash, zsh and fish, and as `''` for PowerShell.
fn quote(arg: &str, shell: Shell) -> String {
    let plain = match shell {
        Shell::Posix => "@%+=:,./-_",
        // PowerShell gives `@`, `%`, `+`, `=` and `,` meanings of their own in places.
        Shell::PowerShell => ":./-_",
    };
    let is_plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || plain.contains(c));
    if is_plain {
        return arg.to_owned();
    }
    match shell {
        Shell::Posix => format!("'{}'", arg.replace('\'', r"'\''")),
        Shell::PowerShell => format!("'{}'", arg.replace('\'', "''")),
    }
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
