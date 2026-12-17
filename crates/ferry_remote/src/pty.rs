//! Running a login shell on a pseudo-terminal.

use std::ffi::{CStr, OsString};
use std::fs::File;
use std::io::{self, Write as _};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::integration::{self, Shell};

pub struct Pty {
    pub terminal: Terminal,
    pub process: ShellProcess,
    /// Where the shell's output is read from.
    pub output: File,
    pub shell: String,
    /// The directory asked for did not exist, so the shell started in the home directory.
    pub missing_cwd: bool,
}

/// `text` as one fish word.
fn fish_quoted(text: &str) -> String {
    format!("'{}'", text.replace('\\', "\\\\").replace('\'', "\\'"))
}

/// The user's login shell: `$SHELL`, else the password database, else `/bin/sh`.
pub fn login_shell() -> String {
    if let Some(shell) = std::env::var_os("SHELL").filter(|shell| !shell.is_empty()) {
        return shell.to_string_lossy().into_owned();
    }
    // SAFETY: getpwuid returns a pointer into static storage or null; we copy the string out
    // before any other call could overwrite it.
    unsafe {
        let entry = libc::getpwuid(libc::getuid());
        if !entry.is_null() && !(*entry).pw_shell.is_null() {
            let shell = CStr::from_ptr((*entry).pw_shell).to_string_lossy();
            if !shell.is_empty() {
                return shell.into_owned();
            }
        }
    }
    "/bin/sh".to_owned()
}

fn winsize(cols: u16, rows: u16) -> libc::winsize {
    libc::winsize {
        ws_row: rows.max(1),
        ws_col: cols.max(1),
        ws_xpixel: 0,
        ws_ypixel: 0,
    }
}

/// Starts the login shell on a new pseudo-terminal of the given size.
/// The directory `cwd` names, with a leading `~` meaning `home`.
pub fn expand_home(cwd: &str, home: &Path) -> std::path::PathBuf {
    if cwd == "~" {
        home.to_owned()
    } else if let Some(rest) = cwd.strip_prefix("~/") {
        home.join(rest)
    } else {
        std::path::PathBuf::from(cwd)
    }
}

/// Starts the login shell. It starts in `cwd` when given and that directory exists, else
/// in the home directory; the returned [`Pty::missing_cwd`] says when `cwd` did not exist.
/// With `integration` (a startup file and the session's integration id), a shell that
/// supports it starts with Ferry's integration loaded (see [`crate::integration`]).
pub fn spawn_login_shell(
    cols: u16,
    rows: u16,
    env: &[(String, String)],
    session: &str,
    cwd: Option<&str>,
    integration: Option<(&Path, u64)>,
) -> io::Result<Pty> {
    let shell = login_shell();
    let mut master: libc::c_int = 0;
    let mut slave: libc::c_int = 0;
    let mut size = winsize(cols, rows);
    // SAFETY: openpty writes two file descriptors into the provided integers.
    let result = unsafe {
        libc::openpty(
            &mut master,
            &mut slave,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            // Linux declares this pointer const, macOS mutable.
            std::ptr::addr_of_mut!(size),
        )
    };
    if result != 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: openpty succeeded, so both descriptors are open and owned by us.
    let (master, slave) = unsafe { (OwnedFd::from_raw_fd(master), OwnedFd::from_raw_fd(slave)) };
    set_cloexec(master.as_raw_fd());

    let program_name = Path::new(&shell)
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .unwrap_or_else(|| "sh".to_owned());
    let mut command = Command::new(&shell);
    match integration.zip(Shell::of(&shell)) {
        // The integration reads the user's startup files as a login shell would.
        Some(((startup, id), Shell::Bash)) => {
            command.arg0(OsString::from(&program_name));
            command.arg("--rcfile").arg(startup).arg("-i");
            command.env(integration::SESSION_ID_ENV, id.to_string());
        }
        Some(((zdotdir, id), Shell::Zsh)) => {
            command.arg0(OsString::from(&program_name));
            command.arg("-i");
            if let Some(original) = std::env::var_os("ZDOTDIR") {
                command.env(integration::ZDOTDIR_ENV, original);
            }
            command.env("ZDOTDIR", zdotdir);
            command.env(integration::SESSION_ID_ENV, id.to_string());
        }
        // fish reads its configuration itself, then the integration.
        Some(((startup, id), Shell::Fish)) => {
            command.arg0(OsString::from(format!("-{program_name}")));
            command.arg("--init-command").arg(format!(
                "source {}",
                fish_quoted(&startup.to_string_lossy())
            ));
            command.env(integration::SESSION_ID_ENV, id.to_string());
        }
        // A leading dash makes it a login shell, as when logging in over SSH. PowerShell's
        // integration is only started on Windows.
        Some((_, Shell::PowerShell)) | None => {
            command.arg0(OsString::from(format!("-{program_name}")));
        }
    }
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let wanted = cwd
        .filter(|cwd| !cwd.trim().is_empty())
        .map(|cwd| expand_home(cwd.trim(), home.as_deref().unwrap_or(Path::new("/"))));
    let missing_cwd = wanted.as_ref().is_some_and(|dir| !dir.is_dir());
    if let Some(dir) = wanted.filter(|dir| dir.is_dir()).or(home) {
        command.current_dir(dir);
    }
    if let Some(path) = crate::outbox::session_path() {
        command.env("PATH", path);
    }
    if let Some(bin) = crate::outbox::worker_bin() {
        command.env(crate::outbox::BIN_ENV, bin);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .env("FERRY_REMOTE_SESSION", session)
        .stdin(Stdio::from(slave.try_clone()?))
        .stdout(Stdio::from(slave.try_clone()?))
        .stderr(Stdio::from(slave));
    // SAFETY: only async-signal-safe calls between fork and exec.
    unsafe {
        command.pre_exec(|| {
            if libc::setsid() < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::ioctl(0, libc::TIOCSCTTY as _, 0) < 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let child = command.spawn()?;
    let master = File::from(master);
    Ok(Pty {
        output: master.try_clone()?,
        terminal: Terminal {
            master,
            shell_pid: child.id(),
        },
        process: ShellProcess(child),
        shell,
        missing_cwd,
    })
}

/// The pseudo-terminal a session's shell runs on.
pub struct Terminal {
    master: File,
    shell_pid: u32,
}

impl Terminal {
    pub fn shell_pid(&self) -> u32 {
        self.shell_pid
    }

    /// Types `data` into the terminal.
    pub fn write_input(&self, data: &[u8]) -> io::Result<()> {
        (&self.master).write_all(data)
    }

    /// Changes the terminal size, which sends `SIGWINCH` to the foreground program.
    pub fn resize(&self, cols: u16, rows: u16) {
        let size = winsize(cols, rows);
        // SAFETY: TIOCSWINSZ reads a winsize from the pointer.
        unsafe {
            libc::ioctl(self.master.as_raw_fd(), libc::TIOCSWINSZ as _, &size);
        }
    }

    /// The current terminal size.
    pub fn size(&self) -> Option<(u16, u16)> {
        let mut size = winsize(1, 1);
        // SAFETY: TIOCGWINSZ writes a winsize to the pointer.
        let result =
            unsafe { libc::ioctl(self.master.as_raw_fd(), libc::TIOCGWINSZ as _, &mut size) };
        (result == 0).then_some((size.ws_col, size.ws_row))
    }

    /// Whether a program other than the shell is in the foreground.
    pub fn is_busy(&self) -> bool {
        // SAFETY: tcgetpgrp on a descriptor we own.
        let foreground = unsafe { libc::tcgetpgrp(self.master.as_raw_fd()) };
        foreground > 0 && foreground as u32 != self.shell_pid
    }

    /// Ends the shell and the programs it started: hangs them up, or with `force` kills them.
    pub fn hang_up(&self, force: bool) {
        // The shell leads its own session, so its process group id is its pid.
        let group = -(self.shell_pid as libc::pid_t);
        let signal = if force { libc::SIGKILL } else { libc::SIGHUP };
        // SAFETY: kill only sends a signal.
        unsafe {
            libc::kill(group, signal);
        }
    }

    /// Lets the output reader finish once the shell has exited. Nothing to do here: the
    /// terminal closes when the shell and everything it started have closed it.
    pub fn close(&self) {}
}

/// The session's shell process.
pub struct ShellProcess(Child);

impl ShellProcess {
    /// Waits for the shell to exit and returns its exit code (128 plus the signal that ended
    /// it, as shells report).
    pub fn wait(mut self) -> i32 {
        use std::os::unix::process::ExitStatusExt as _;
        self.0
            .wait()
            .ok()
            .and_then(|status| {
                status
                    .code()
                    .or_else(|| status.signal().map(|signal| 128 + signal))
            })
            .unwrap_or(-1)
    }
}

fn set_cloexec(fd: libc::c_int) {
    // SAFETY: fcntl on a descriptor we own.
    unsafe {
        let flags = libc::fcntl(fd, libc::F_GETFD);
        if flags >= 0 {
            libc::fcntl(fd, libc::F_SETFD, flags | libc::FD_CLOEXEC);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::expand_home;

    #[test]
    fn expands_the_home_directory() {
        let home = Path::new("/home/me");
        assert_eq!(expand_home("~", home), Path::new("/home/me"));
        assert_eq!(
            expand_home("~/repos/demo", home),
            Path::new("/home/me/repos/demo")
        );
        assert_eq!(expand_home("/srv/x", home), Path::new("/srv/x"));
        assert_eq!(expand_home("~other/x", home), Path::new("~other/x"));
    }
}
