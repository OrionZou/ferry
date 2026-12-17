//! Running a shell on a Windows pseudo console (ConPTY).
//!
//! The shell runs in a job object of its own, so that ending the session also ends the
//! programs it started, and so that the session counts as busy while any of them runs.

use std::collections::BTreeMap;
use std::ffi::{c_void, OsStr, OsString};
use std::fs::File;
use std::io::{self, Write as _};
use std::os::windows::ffi::OsStrExt as _;
use std::os::windows::io::{FromRawHandle as _, OwnedHandle, RawHandle};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows::Win32::System::Console::{COORD, HPCON};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectBasicAccountingInformation,
    JobObjectExtendedLimitInformation, QueryInformationJobObject, SetInformationJobObject,
    TerminateJobObject, JOBOBJECT_BASIC_ACCOUNTING_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Pipes::CreatePipe;
use windows::Win32::System::Threading::{
    CreateProcessW, DeleteProcThreadAttributeList, GetExitCodeProcess,
    InitializeProcThreadAttributeList, ResumeThread, UpdateProcThreadAttribute,
    WaitForSingleObject, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT,
    EXTENDED_STARTUPINFO_PRESENT, INFINITE, LPPROC_THREAD_ATTRIBUTE_LIST, PROCESS_INFORMATION,
    PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE, STARTF_USESTDHANDLES, STARTUPINFOEXW,
};

use crate::conpty;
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

/// A handle that is closed when dropped and may be used from any thread.
struct Handle(HANDLE);

// SAFETY: kernel handles may be used from any thread.
unsafe impl Send for Handle {}
// SAFETY: as above; the calls made on them are thread-safe.
unsafe impl Sync for Handle {}

impl Drop for Handle {
    fn drop(&mut self) {
        // SAFETY: the handle is owned and closed once.
        let _ = unsafe { CloseHandle(self.0) };
    }
}

/// A pipe end as a `File`, which owns and closes it.
fn file(handle: HANDLE) -> File {
    // SAFETY: the handle was just created and is owned by nobody else.
    File::from(unsafe { OwnedHandle::from_raw_handle(handle.0 as RawHandle) })
}

/// The shell sessions run: `$FERRY_REMOTE_SHELL`, else PowerShell 7 when installed, else
/// Windows PowerShell.
pub fn login_shell() -> String {
    if let Some(shell) = std::env::var_os("FERRY_REMOTE_SHELL").filter(|s| !s.is_empty()) {
        return shell.to_string_lossy().into_owned();
    }
    if let Some(pwsh) = find_on_path("pwsh.exe") {
        return pwsh.to_string_lossy().into_owned();
    }
    let root = std::env::var_os("SystemRoot").unwrap_or_else(|| OsString::from(r"C:\Windows"));
    PathBuf::from(root)
        .join(r"System32\WindowsPowerShell\v1.0\powershell.exe")
        .to_string_lossy()
        .into_owned()
}

fn find_on_path(program: &str) -> Option<PathBuf> {
    std::env::split_paths(&std::env::var_os("PATH")?)
        .map(|dir| dir.join(program))
        .find(|path| path.is_file())
}

/// The directory `cwd` names, with a leading `~` meaning `home`.
pub fn expand_home(cwd: &str, home: &Path) -> PathBuf {
    if cwd == "~" {
        home.to_owned()
    } else if let Some(rest) = cwd.strip_prefix("~/").or_else(|| cwd.strip_prefix("~\\")) {
        home.join(rest)
    } else {
        PathBuf::from(cwd)
    }
}

fn wide(text: &OsStr) -> Vec<u16> {
    text.encode_wide().chain([0]).collect()
}

/// `arg` quoted for a Windows command line, as programs split it with the usual rules.
fn quote_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.contains([' ', '\t', '"']) {
        return arg.to_owned();
    }
    let mut quoted = String::from('"');
    let mut backslashes = 0;
    for c in arg.chars() {
        match c {
            '\\' => backslashes += 1,
            '"' => {
                quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                quoted.push('"');
                backslashes = 0;
            }
            c => {
                quoted.push_str(&"\\".repeat(backslashes));
                quoted.push(c);
                backslashes = 0;
            }
        }
    }
    quoted.push_str(&"\\".repeat(backslashes * 2));
    quoted.push('"');
    quoted
}

/// This process's environment with `extra` added, as the sorted block `CreateProcessW` takes.
fn environment_block(extra: &[(String, String)]) -> Vec<u16> {
    // Windows sorts the block by name without regard to case, and names are unique that way.
    let mut variables: BTreeMap<String, (OsString, OsString)> = BTreeMap::new();
    for (key, value) in std::env::vars_os() {
        variables.insert(key.to_string_lossy().to_uppercase(), (key, value));
    }
    for (key, value) in extra {
        variables.insert(key.to_uppercase(), (key.into(), value.into()));
    }
    let mut block = Vec::new();
    for (key, value) in variables.values() {
        block.extend(key.encode_wide());
        block.push(u16::from(b'='));
        block.extend(value.encode_wide());
        block.push(0);
    }
    block.push(0);
    block
}

fn coord(cols: u16, rows: u16) -> COORD {
    COORD {
        X: cols.clamp(1, i16::MAX as u16) as i16,
        Y: rows.clamp(1, i16::MAX as u16) as i16,
    }
}

/// Starts the shell on a new pseudo console of the given size. It starts in `cwd` when given
/// and that directory exists, else in the home directory; the returned [`Pty::missing_cwd`]
/// says when `cwd` did not exist.
/// With `integration` (a startup file and the session's integration id), PowerShell starts with
/// Ferry's integration loaded (see [`crate::integration`]), which reads the user's profiles.
pub fn spawn_login_shell(
    cols: u16,
    rows: u16,
    env: &[(String, String)],
    session: &str,
    cwd: Option<&str>,
    integration: Option<(&Path, u64)>,
) -> io::Result<Pty> {
    let shell = login_shell();
    let home = std::env::var_os("USERPROFILE").map(PathBuf::from);
    let wanted = cwd
        .filter(|cwd| !cwd.trim().is_empty())
        .map(|cwd| expand_home(cwd.trim(), home.as_deref().unwrap_or(Path::new(r"C:\"))));
    let missing_cwd = wanted.as_ref().is_some_and(|dir| !dir.is_dir());
    let directory = wanted.filter(|dir| dir.is_dir()).or(home);

    let integration = integration.filter(|_| Shell::of(&shell) == Some(Shell::PowerShell));
    let mut variables = env.to_vec();
    if let Some(path) = crate::outbox::session_path() {
        variables.push(("Path".to_owned(), path.to_string_lossy().into_owned()));
    }
    if let Some(bin) = crate::outbox::worker_bin() {
        variables.push((
            crate::outbox::BIN_ENV.to_owned(),
            bin.to_string_lossy().into_owned(),
        ));
    }
    variables.push(("FERRY_REMOTE_SESSION".to_owned(), session.to_owned()));
    if let Some((_, id)) = integration {
        variables.push((integration::SESSION_ID_ENV.to_owned(), id.to_string()));
    }
    let environment = environment_block(&variables);

    let program_name = Path::new(&shell)
        .file_name()
        .map(|name| name.to_string_lossy().to_lowercase())
        .unwrap_or_default();
    let mut command_line = quote_arg(&shell);
    if program_name.starts_with("powershell") || program_name.starts_with("pwsh") {
        command_line.push_str(" -NoLogo");
    }
    if let Some((startup, _)) = integration {
        // The integration reads the profiles itself, after it is set up. Scripts may not run
        // under the default execution policy; this one runs for this process only.
        let path = startup.to_string_lossy().replace('\'', "''");
        command_line.push_str(" -NoProfile -NoExit -ExecutionPolicy Bypass -Command ");
        command_line.push_str(&quote_arg(&format!(". '{path}'")));
    }
    let mut command_line = wide(OsStr::new(&command_line));
    let directory = directory.map(|dir| wide(dir.as_os_str()));

    // SAFETY: plain Win32 calls; every handle created is owned by a `Handle` or `File` (or
    // closed) before returning, and the attribute list outlives the CreateProcessW call.
    unsafe {
        let (mut input_read, mut input_write) = (HANDLE::default(), HANDLE::default());
        CreatePipe(&mut input_read, &mut input_write, None, 0)?;
        let input_read = Handle(input_read);
        let input = file(input_write);
        let (mut output_read, mut output_write) = (HANDLE::default(), HANDLE::default());
        CreatePipe(&mut output_read, &mut output_write, None, 0)?;
        let output = file(output_read);
        let output_write = Handle(output_write);

        let console = conpty::create(coord(cols, rows), input_read.0, output_write.0)?;
        let console = PseudoConsole(Mutex::new(Some(console)));
        // The pseudo console holds its own references to these.
        drop(input_read);
        drop(output_write);

        let mut list_size = 0;
        let _ = InitializeProcThreadAttributeList(None, 1, None, &mut list_size);
        let mut list_buffer = vec![0u8; list_size];
        let list = LPPROC_THREAD_ATTRIBUTE_LIST(list_buffer.as_mut_ptr().cast());
        InitializeProcThreadAttributeList(Some(list), 1, None, &mut list_size)?;
        let hpc = console.0.lock().expect("console lock").expect("open");
        let attribute_result = UpdateProcThreadAttribute(
            list,
            0,
            PROC_THREAD_ATTRIBUTE_PSEUDOCONSOLE as usize,
            Some(hpc.0 as *const c_void),
            std::mem::size_of::<HPCON>(),
            None,
            None,
        );
        if let Err(error) = attribute_result {
            DeleteProcThreadAttributeList(list);
            return Err(error.into());
        }

        let mut startup = STARTUPINFOEXW::default();
        startup.StartupInfo.cb = std::mem::size_of::<STARTUPINFOEXW>() as u32;
        // Without this the shell would use the daemon's own standard handles (its log file)
        // instead of the pseudo console.
        startup.StartupInfo.dwFlags = STARTF_USESTDHANDLES;
        startup.StartupInfo.hStdInput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdOutput = INVALID_HANDLE_VALUE;
        startup.StartupInfo.hStdError = INVALID_HANDLE_VALUE;
        startup.lpAttributeList = list;

        let mut information = PROCESS_INFORMATION::default();
        let created = CreateProcessW(
            PCWSTR::null(),
            Some(PWSTR(command_line.as_mut_ptr())),
            None,
            None,
            false,
            EXTENDED_STARTUPINFO_PRESENT | CREATE_UNICODE_ENVIRONMENT | CREATE_SUSPENDED,
            Some(environment.as_ptr().cast()),
            match &directory {
                Some(directory) => PCWSTR(directory.as_ptr()),
                None => PCWSTR::null(),
            },
            &startup.StartupInfo,
            &mut information,
        );
        DeleteProcThreadAttributeList(list);
        created?;
        let process = Handle(information.hProcess);
        let thread = Handle(information.hThread);

        let job = Handle(CreateJobObjectW(None, PCWSTR::null())?);
        // The session's programs end with the daemon, as on Unix when its terminal closes.
        let mut limits = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        limits.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        SetInformationJobObject(
            job.0,
            JobObjectExtendedLimitInformation,
            std::ptr::addr_of!(limits).cast(),
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        )?;
        if let Err(error) = AssignProcessToJobObject(job.0, process.0) {
            let _ = windows::Win32::System::Threading::TerminateProcess(process.0, 1);
            return Err(error.into());
        }
        ResumeThread(thread.0);

        Ok(Pty {
            terminal: Terminal {
                console,
                input: Mutex::new(input),
                job,
                size: Mutex::new((cols.max(1), rows.max(1))),
                shell_pid: information.dwProcessId,
            },
            process: ShellProcess { process },
            output,
            shell,
            missing_cwd,
        })
    }
}

/// A pseudo console, closed once.
struct PseudoConsole(Mutex<Option<HPCON>>);

// SAFETY: a pseudo console handle may be used from any thread; the mutex orders the calls.
unsafe impl Send for PseudoConsole {}
// SAFETY: as above.
unsafe impl Sync for PseudoConsole {}

/// The pseudo console a session's shell runs on.
pub struct Terminal {
    console: PseudoConsole,
    input: Mutex<File>,
    job: Handle,
    size: Mutex<(u16, u16)>,
    shell_pid: u32,
}

impl Terminal {
    pub fn shell_pid(&self) -> u32 {
        self.shell_pid
    }

    /// Types `data` into the terminal.
    pub fn write_input(&self, data: &[u8]) -> io::Result<()> {
        self.input.lock().expect("input lock").write_all(data)
    }

    pub fn resize(&self, cols: u16, rows: u16) {
        let console = self.console.0.lock().expect("console lock");
        if let Some(console) = *console {
            // SAFETY: the pseudo console is open while the lock is held.
            if unsafe { conpty::resize(console, coord(cols, rows)) }.is_ok() {
                *self.size.lock().expect("size lock") = (cols.max(1), rows.max(1));
            }
        }
    }

    pub fn size(&self) -> Option<(u16, u16)> {
        Some(*self.size.lock().expect("size lock"))
    }

    /// Whether the shell has started a program that is still running.
    pub fn is_busy(&self) -> bool {
        let mut accounting = JOBOBJECT_BASIC_ACCOUNTING_INFORMATION::default();
        // SAFETY: writes at most the given size into `accounting`.
        let result = unsafe {
            QueryInformationJobObject(
                Some(self.job.0),
                JobObjectBasicAccountingInformation,
                std::ptr::addr_of_mut!(accounting).cast(),
                std::mem::size_of::<JOBOBJECT_BASIC_ACCOUNTING_INFORMATION>() as u32,
                None,
            )
        };
        result.is_ok() && accounting.ActiveProcesses > 1
    }

    /// Ends the shell and the programs it started. Windows has no gentler way that reaches
    /// them all, so `force` makes no difference.
    pub fn hang_up(&self, _force: bool) {
        // SAFETY: ends the processes in a job we own.
        let _ = unsafe { TerminateJobObject(self.job.0, 1) };
    }

    /// Closes the pseudo console once the shell has exited, which ends the output.
    pub fn close(&self) {
        if let Some(console) = self.console.0.lock().expect("console lock").take() {
            // SAFETY: closed once; taken out of the lock so nothing uses it afterwards.
            unsafe { conpty::close(console) };
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.close();
    }
}

/// The session's shell process.
pub struct ShellProcess {
    process: Handle,
}

impl ShellProcess {
    /// Waits for the shell to exit and returns its exit code.
    pub fn wait(self) -> i32 {
        // SAFETY: waits on and reads from a process handle we own.
        unsafe {
            if WaitForSingleObject(self.process.0, INFINITE) != WAIT_OBJECT_0 {
                return -1;
            }
            let mut code = 0u32;
            match GetExitCodeProcess(self.process.0, &mut code) {
                Ok(()) => code as i32,
                Err(_) => -1,
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{expand_home, quote_arg};

    #[test]
    fn expands_the_home_directory() {
        let home = Path::new(r"C:\Users\me");
        assert_eq!(expand_home("~", home), Path::new(r"C:\Users\me"));
        assert_eq!(
            expand_home("~/repos", home),
            Path::new(r"C:\Users\me\repos")
        );
        assert_eq!(expand_home(r"D:\x", home), Path::new(r"D:\x"));
    }

    #[test]
    fn quotes_arguments_as_windows_programs_split_them() {
        assert_eq!(quote_arg(r"C:\a\b.exe"), r"C:\a\b.exe");
        assert_eq!(
            quote_arg(r"C:\Program Files\x.exe"),
            r#""C:\Program Files\x.exe""#
        );
        assert_eq!(quote_arg(r#"say "hi""#), r#""say \"hi\"""#);
        assert_eq!(quote_arg(r"dir with space\"), r#""dir with space\\""#);
        assert_eq!(quote_arg(""), r#""""#);
    }
}
