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

/// Checks a zellij session name typed by the user and returns it trimmed.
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

/// What is known about the remote host that the mosh command needs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteTools<'a> {
    pub mosh_server: &'a str,
    pub zellij: &'a str,
    /// `uname -s` of the remote host.
    pub os: &'a str,
    pub utf8_locale: bool,
}

/// The shell command that connects to `target` with mosh and attaches to the zellij session
/// `session`, creating it if it does not exist. `session` must have passed
/// [`validate_session_name`].
pub fn mosh_command(
    config_path: &Path,
    target: &Target,
    tools: &RemoteTools<'_>,
    session: &str,
) -> String {
    let mut ssh = vec![
        "ssh".to_owned(),
        "-F".to_owned(),
        config_path.display().to_string(),
    ];
    let destination = match target {
        Target::Alias(alias) => alias.clone(),
        Target::Address { host, user, port } => {
            if *port != 22 {
                ssh.push("-p".to_owned());
                ssh.push(port.to_string());
            }
            destination(host, user.as_deref())
        }
    };
    let ssh = join_quoted(&ssh);

    // mosh-server refuses to start without a UTF-8 locale, which non-interactive logins often
    // lack. macOS has no `C.UTF-8`.
    let server = if tools.utf8_locale {
        quote(tools.mosh_server)
    } else {
        let locale = if tools.os == "Darwin" {
            "en_US.UTF-8"
        } else {
            "C.UTF-8"
        };
        format!("env LC_ALL={locale} {}", quote(tools.mosh_server))
    };

    join_quoted(&[
        "mosh".to_owned(),
        format!("--ssh={ssh}"),
        format!("--server={server}"),
        destination,
        "--".to_owned(),
        tools.zellij.to_owned(),
        "attach".to_owned(),
        "--create".to_owned(),
        session.to_owned(),
    ])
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
