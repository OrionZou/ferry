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

/// The `ssh` options that select `target`, for `ferry-ssh-worker` (which passes them on).
fn worker_target_args(config_path: &Path, target: &Target) -> Vec<String> {
    let mut args = vec!["-F".to_owned(), config_path.display().to_string()];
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

/// The arguments for `ferry-ssh-worker` that check `target` without asking for anything,
/// installing the worker there if it has none.
pub fn worker_list_args(config_path: &Path, target: &Target) -> Vec<String> {
    let mut args = vec![
        "--list".to_owned(),
        "--json".to_owned(),
        "--batch".to_owned(),
        "--install".to_owned(),
    ];
    args.extend(worker_target_args(config_path, target));
    args
}

/// The arguments for `ferry-ssh-worker` that end the running session `session` on `target`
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
/// `ferry-ssh-worker`, creating it if it does not exist. `session` must have passed
/// [`validate_session_name`].
/// With `history_bytes`, that much earlier output is replayed when attaching (the worker's
/// default otherwise). A session that is started gets `cwd` (on the remote host, where `~`
/// is expanded) as its directory.
pub fn worker_attach_command(
    worker: &Path,
    config_path: &Path,
    target: &Target,
    session: &str,
    history_bytes: Option<u64>,
    cwd: Option<&str>,
) -> String {
    let mut args = vec![worker.display().to_string()];
    if let Some(bytes) = history_bytes {
        args.push("--history".to_owned());
        args.push(bytes.to_string());
    }
    if let Some(cwd) = cwd.map(str::trim).filter(|cwd| !cwd.is_empty()) {
        args.push("--cwd".to_owned());
        args.push(cwd.to_owned());
    }
    args.extend(worker_target_args(config_path, target));
    args.push(session.to_owned());
    join_quoted(&args)
}

/// The command, run in a remote session, that prints the session's earlier output with the
/// worker at `remote_worker` (a path on the remote host). It starts with a space so that
/// shells set to ignore such commands keep it out of their history.
pub fn remote_history_command(remote_worker: &str) -> String {
    format!(" {} history --before-attach", quote(remote_worker))
}

/// The shell command that logs in to `target` with plain `ssh`, so that the user can confirm
/// the host's key or type a password.
pub fn ssh_login_command(config_path: &Path, target: &Target) -> String {
    let mut args = vec![
        "ssh".to_owned(),
        "-F".to_owned(),
        config_path.display().to_string(),
    ];
    args.extend(target.ssh_args());
    join_quoted(&args)
}

fn join_quoted(args: &[String]) -> String {
    args.iter()
        .map(|arg| quote(arg))
        .collect::<Vec<_>>()
        .join(" ")
}

/// Quotes `arg` for bash, zsh and fish alike: single quotes, with embedded single quotes
/// written as `'\''`.
fn quote(arg: &str) -> String {
    let is_plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "@%+=:,./-_".contains(c));
    if is_plain {
        arg.to_owned()
    } else {
        format!("'{}'", arg.replace('\'', r"'\''"))
    }
}

#[cfg(test)]
#[path = "command_tests.rs"]
mod tests;
