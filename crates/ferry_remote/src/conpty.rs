//! The pseudo console sessions run on, on Windows.
//!
//! The one Windows comes with draws the console's screen and sends the drawing, putting the
//! control strings a program writes (such as the shell integration's messages) ahead of text
//! written before them, which puts a command's output after the message saying it finished.
//! The one Windows Terminal ships (`conpty.dll` with `OpenConsole.exe`, which Ferry ships too)
//! keeps them in order. The worker carries it, writes it next to itself once per version, and
//! uses it; the system's is the fallback when that fails.

use std::mem::transmute;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::{fs, io};

use windows::core::{s, HRESULT, HSTRING, PCWSTR};
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::Console::{
    ClosePseudoConsole, CreatePseudoConsole, ResizePseudoConsole, COORD, HPCON,
};
use windows::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};

#[cfg(target_arch = "x86_64")]
mod files {
    pub const ARCH: &str = "x64";
    pub const CONPTY_DLL: &[u8] = include_bytes!("../../../app/assets/windows/x64/conpty.dll");
    pub const OPEN_CONSOLE: &[u8] =
        include_bytes!("../../../app/assets/windows/x64/OpenConsole.exe");
}
#[cfg(target_arch = "aarch64")]
mod files {
    pub const ARCH: &str = "arm64";
    pub const CONPTY_DLL: &[u8] = include_bytes!("../../../app/assets/windows/arm64/conpty.dll");
    pub const OPEN_CONSOLE: &[u8] =
        include_bytes!("../../../app/assets/windows/arm64/OpenConsole.exe");
}

type CreateFn = unsafe extern "system" fn(COORD, HANDLE, HANDLE, u32, *mut HPCON) -> HRESULT;
type ResizeFn = unsafe extern "system" fn(HPCON, COORD) -> HRESULT;
type CloseFn = unsafe extern "system" fn(HPCON);

/// The functions of the bundled pseudo console.
struct Bundled {
    create: CreateFn,
    resize: ResizeFn,
    close: CloseFn,
}

/// The bundled pseudo console, if it could be set up.
fn bundled() -> Option<&'static Bundled> {
    static BUNDLED: OnceLock<Option<Bundled>> = OnceLock::new();
    BUNDLED
        .get_or_init(|| match load() {
            Ok(bundled) => Some(bundled),
            Err(error) => {
                crate::daemon::log(&format!(
                    "using the system's pseudo console: the bundled one is unavailable: {error}"
                ));
                None
            }
        })
        .as_ref()
}

fn load() -> io::Result<Bundled> {
    let exe = std::env::current_exe()?;
    let dir = exe
        .parent()
        .ok_or_else(|| io::Error::other("the worker has no directory"))?
        .join(format!("conpty-{}", env!("CARGO_PKG_VERSION")));
    let dll = dir.join("conpty.dll");
    // conpty.dll starts OpenConsole.exe from the folder named after the architecture.
    write_once(&dll, files::CONPTY_DLL)?;
    write_once(
        &dir.join(files::ARCH).join("OpenConsole.exe"),
        files::OPEN_CONSOLE,
    )?;
    let path = HSTRING::from(dll.as_os_str());
    // SAFETY: loads a library by its full path and looks up functions with the signatures it
    // documents; the library stays loaded for the life of the process.
    unsafe {
        let module = LoadLibraryW(PCWSTR::from_raw(path.as_ptr())).map_err(io::Error::other)?;
        let missing = |name: &str| io::Error::other(format!("conpty.dll has no {name}"));
        let create = GetProcAddress(module, s!("CreatePseudoConsole"))
            .ok_or_else(|| missing("CreatePseudoConsole"))?;
        let resize = GetProcAddress(module, s!("ResizePseudoConsole"))
            .ok_or_else(|| missing("ResizePseudoConsole"))?;
        let close = GetProcAddress(module, s!("ClosePseudoConsole"))
            .ok_or_else(|| missing("ClosePseudoConsole"))?;
        Ok(Bundled {
            create: transmute::<unsafe extern "system" fn() -> isize, CreateFn>(create),
            resize: transmute::<unsafe extern "system" fn() -> isize, ResizeFn>(resize),
            close: transmute::<unsafe extern "system" fn() -> isize, CloseFn>(close),
        })
    }
}

/// Writes `contents` to `path` unless a file of that size is there, never leaving it half
/// written.
fn write_once(path: &Path, contents: &[u8]) -> io::Result<()> {
    if fs::metadata(path).is_ok_and(|metadata| metadata.len() == contents.len() as u64) {
        return Ok(());
    }
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::other("no directory"))?;
    fs::create_dir_all(dir)?;
    let partial: PathBuf = path.with_extension(format!("{}.part", std::process::id()));
    fs::write(&partial, contents)?;
    match fs::rename(&partial, path) {
        Ok(()) => Ok(()),
        // Another daemon wrote it meanwhile, and may be using it.
        Err(_) if fs::metadata(path).is_ok_and(|m| m.len() == contents.len() as u64) => {
            let _ = fs::remove_file(&partial);
            Ok(())
        }
        Err(error) => {
            let _ = fs::remove_file(&partial);
            Err(error)
        }
    }
}

/// Creates a pseudo console of `size` reading the input from `input` and writing the output
/// to `output`.
///
/// # Safety
/// The handles must be valid pipe handles.
pub unsafe fn create(size: COORD, input: HANDLE, output: HANDLE) -> windows::core::Result<HPCON> {
    match bundled() {
        Some(bundled) => {
            let mut console = HPCON::default();
            (bundled.create)(size, input, output, 0, &mut console).ok()?;
            Ok(console)
        }
        None => CreatePseudoConsole(size, input, output, 0),
    }
}

/// # Safety
/// `console` must be open, and made by [`create`].
pub unsafe fn resize(console: HPCON, size: COORD) -> windows::core::Result<()> {
    match bundled() {
        Some(bundled) => (bundled.resize)(console, size).ok(),
        None => ResizePseudoConsole(console, size),
    }
}

/// # Safety
/// `console` must be open, and made by [`create`]; it is closed once.
pub unsafe fn close(console: HPCON) {
    match bundled() {
        Some(bundled) => (bundled.close)(console),
        None => ClosePseudoConsole(console),
    }
}
