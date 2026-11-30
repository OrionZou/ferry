//! Running a login shell on a pseudo-terminal.

use std::ffi::{CStr, OsString};
use std::fs::File;
use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt as _;
use std::path::Path;
use std::process::{Child, Command, Stdio};

pub struct Pty {
    pub master: File,
    pub child: Child,
    pub shell: String,
    /// The directory asked for did not exist, so the shell started in the home directory.
    pub missing_cwd: bool,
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
pub fn spawn_login_shell(
    cols: u16,
    rows: u16,
    env: &[(String, String)],
    session: &str,
    cwd: Option<&str>,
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
    // A leading dash makes it a login shell, as when logging in over SSH.
    command.arg0(OsString::from(format!("-{program_name}")));
    let home = std::env::var_os("HOME").map(std::path::PathBuf::from);
    let wanted = cwd
        .filter(|cwd| !cwd.trim().is_empty())
        .map(|cwd| expand_home(cwd.trim(), home.as_deref().unwrap_or(Path::new("/"))));
    let missing_cwd = wanted.as_ref().is_some_and(|dir| !dir.is_dir());
    if let Some(dir) = wanted.filter(|dir| dir.is_dir()).or(home) {
        command.current_dir(dir);
    }
    for (key, value) in env {
        command.env(key, value);
    }
    command
        .env("FERRY_SSH_WORKER_SESSION", session)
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
    Ok(Pty {
        master: File::from(master),
        child,
        shell,
        missing_cwd,
    })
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

/// Changes the terminal size, which sends `SIGWINCH` to the foreground program.
pub fn resize(master: &File, cols: u16, rows: u16) {
    let size = winsize(cols, rows);
    // SAFETY: TIOCSWINSZ reads a winsize from the pointer.
    unsafe {
        libc::ioctl(master.as_raw_fd(), libc::TIOCSWINSZ as _, &size);
    }
}

/// The current terminal size.
pub fn size(master: &File) -> Option<(u16, u16)> {
    let mut size = winsize(1, 1);
    // SAFETY: TIOCGWINSZ writes a winsize to the pointer.
    let result = unsafe { libc::ioctl(master.as_raw_fd(), libc::TIOCGWINSZ as _, &mut size) };
    (result == 0).then_some((size.ws_col, size.ws_row))
}

/// Whether a program other than the shell (`shell_pid`) is in the foreground.
pub fn is_busy(master: &File, shell_pid: u32) -> bool {
    // SAFETY: tcgetpgrp on a descriptor we own.
    let foreground = unsafe { libc::tcgetpgrp(master.as_raw_fd()) };
    foreground > 0 && foreground as u32 != shell_pid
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
