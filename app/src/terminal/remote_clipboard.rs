//! Pasting files into remote ferry-remote sessions.
//!
//! Images and copied files pasted into a pane attached to a remote session go into the
//! clipboard folder (`~/.ferry/clipboard`), which the attached ferry-remote mirrors to the
//! host (see the worker's `clipboard` module), and their paths on the host are pasted instead,
//! so that programs there, such as an AI agent, can read them. Text pastes as before.
//!
//! The folder holds files of at most [`MAX_FILE_BYTES`] and [`MAX_TOTAL_BYTES`] in all; the
//! least recently used go first. A file's modification time is when it was last used.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use std::{fs, io};

use sha2::{Digest, Sha256};
use warpui::clipboard::ClipboardContent;

/// The largest file pasted, and the most the folder holds (as for the user's synced clipboard).
pub const MAX_FILE_BYTES: u64 = 20 << 20;
pub const MAX_TOTAL_BYTES: u64 = 50 << 20;

/// The environment variable that names the folder to ferry-remote.
pub const DIR_ENV: &str = "FERRY_CLIPBOARD_DIR";

/// The clipboard folder on this computer.
pub fn dir() -> PathBuf {
    warp_core::paths::warp_home_config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".ferry"))
        .join("clipboard")
}

/// What pasting the clipboard into a remote session comes to.
#[derive(Debug, PartialEq, Eq)]
pub enum Paste {
    /// The clipboard holds no images or files: paste its text as usual.
    Text,
    /// The files were put into the clipboard folder under these names.
    Files(Vec<String>),
    /// A file is too large to paste this way (its name).
    TooLarge(String),
    Failed(String),
}

/// A file to put into the folder: its contents and a name to start from.
struct Pasted {
    data: Vec<u8>,
    name: String,
}

/// Puts the clipboard's images or copied files into the folder.
pub fn store(content: &ClipboardContent) -> Paste {
    store_in(&dir(), content)
}

pub(crate) fn store_in(dir: &Path, content: &ClipboardContent) -> Paste {
    let pasted = match pasted_files(content) {
        Ok(pasted) if pasted.is_empty() => return Paste::Text,
        Ok(pasted) => pasted,
        Err(paste) => return paste,
    };
    match store_files(dir, pasted) {
        Ok(names) => Paste::Files(names),
        Err(error) => Paste::Failed(format!("{error:#}")),
    }
}

/// Puts files from elsewhere (a viewer of a shared session hands them over) into the folder,
/// as if they were pasted: each is its name and contents.
pub fn store_received(files: Vec<(String, Vec<u8>)>) -> Paste {
    store_received_in(&dir(), files)
}

pub(crate) fn store_received_in(dir: &Path, files: Vec<(String, Vec<u8>)>) -> Paste {
    if files.is_empty() {
        return Paste::Text;
    }
    let mut pasted = Vec::new();
    for (name, data) in files {
        if data.len() as u64 > MAX_FILE_BYTES {
            return Paste::TooLarge(name);
        }
        pasted.push(Pasted { data, name });
    }
    match store_files(dir, pasted) {
        Ok(names) => Paste::Files(names),
        Err(error) => Paste::Failed(format!("{error:#}")),
    }
}

/// The images, or else the copied files, on the clipboard.
fn pasted_files(content: &ClipboardContent) -> Result<Vec<Pasted>, Paste> {
    if let Some(images) = content.images.as_ref().filter(|images| !images.is_empty()) {
        let mut pasted = Vec::new();
        for image in images {
            let extension = match image.mime_type.as_str() {
                "image/jpeg" => "jpg",
                "image/gif" => "gif",
                "image/webp" => "webp",
                "image/bmp" => "bmp",
                "image/tiff" => "tiff",
                _ => "png",
            };
            let name = image
                .filename
                .clone()
                .unwrap_or_else(|| format!("screenshot.{extension}"));
            if image.data.len() as u64 > MAX_FILE_BYTES {
                return Err(Paste::TooLarge(name));
            }
            pasted.push(Pasted {
                data: image.data.clone(),
                name,
            });
        }
        return Ok(pasted);
    }
    let Some(paths) = copied_file_paths(content) else {
        return Ok(Vec::new());
    };
    let mut pasted = Vec::new();
    for path in paths {
        let path = Path::new(&path);
        let Ok(metadata) = fs::metadata(path) else {
            return Ok(Vec::new());
        };
        // Folders paste as their paths, as before.
        if !metadata.is_file() {
            return Ok(Vec::new());
        }
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| "file".to_owned());
        if metadata.len() > MAX_FILE_BYTES {
            return Err(Paste::TooLarge(name));
        }
        let data = fs::read(path).map_err(|error| Paste::Failed(error.to_string()))?;
        pasted.push(Pasted { data, name });
    }
    Ok(pasted)
}

/// The files copied in a file manager. On Linux the clipboard only has text, and a line that
/// happens to be a path is text the user copied unless it is a `file://` address, which file
/// managers use.
fn copied_file_paths(content: &ClipboardContent) -> Option<Vec<String>> {
    let paths = content.paths.clone().filter(|paths| !paths.is_empty())?;
    if cfg!(any(target_os = "linux", target_os = "freebsd")) {
        let lines: Vec<&str> = content
            .plain_text
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .collect();
        if lines.is_empty() || !lines.iter().all(|line| line.starts_with("file://")) {
            return None;
        }
    }
    Some(paths)
}

/// Writes the files into the folder, or reuses a file there with the same contents, and makes
/// room by removing the least recently used. Returns the files' names.
fn store_files(dir: &Path, pasted: Vec<Pasted>) -> io::Result<Vec<String>> {
    fs::create_dir_all(dir)?;
    let existing = existing_files(dir);
    let mut by_hash: HashMap<String, String> = existing
        .iter()
        .filter_map(|file| Some((sha256_of(&dir.join(&file.name)).ok()?, file.name.clone())))
        .collect();
    let stamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let mut names = Vec::new();
    for file in pasted {
        let hash = hex(&Sha256::digest(&file.data));
        if let Some(name) = by_hash.get(&hash) {
            // Pasted again: it is used now.
            let _ = fs::File::options()
                .append(true)
                .open(dir.join(name))
                .and_then(|handle| handle.set_modified(SystemTime::now()));
            names.push(name.clone());
            continue;
        }
        let base = format!("{stamp}-{}", safe_name(&file.name));
        let mut name = base.clone();
        let mut counter = 2;
        while dir.join(&name).exists() || names.contains(&name) {
            name = with_suffix(&base, counter);
            counter += 1;
        }
        let partial = dir.join(format!(".{name}.part"));
        fs::write(&partial, &file.data)?;
        fs::rename(&partial, dir.join(&name))?;
        by_hash.insert(hash, name.clone());
        names.push(name);
    }
    make_room(dir, &names);
    Ok(names)
}

struct ExistingFile {
    name: String,
    size: u64,
    used: SystemTime,
}

fn existing_files(dir: &Path) -> Vec<ExistingFile> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    read_dir
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let metadata = entry.metadata().ok()?;
            (metadata.is_file() && !name.starts_with('.')).then(|| ExistingFile {
                name,
                size: metadata.len(),
                used: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
            })
        })
        .collect()
}

/// Removes the least recently used files, other than `keep`, until the folder fits.
pub(crate) fn make_room(dir: &Path, keep: &[String]) {
    let mut files = existing_files(dir);
    let mut total: u64 = files.iter().map(|file| file.size).sum();
    files.sort_by_key(|file| file.used);
    for file in files {
        if total <= MAX_TOTAL_BYTES {
            break;
        }
        if keep.contains(&file.name) {
            continue;
        }
        if fs::remove_file(dir.join(&file.name)).is_ok() {
            total -= file.size;
        }
    }
}

fn sha256_of(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// A name that can be typed into a shell unquoted and is valid on every host: letters,
/// digits, `.`, `-` and `_`; anything else becomes `_`.
fn safe_name(name: &str) -> String {
    let name: String = name
        .chars()
        .map(|c| {
            if c.is_alphanumeric() || matches!(c, '.' | '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let name = name.trim_start_matches('.');
    let name: String = name.chars().take(120).collect();
    if name.is_empty() {
        "file".to_owned()
    } else {
        name
    }
}

/// `name` with `-N` before its extension.
fn with_suffix(name: &str, n: u32) -> String {
    match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => format!("{stem}-{n}.{extension}"),
        _ => format!("{name}-{n}"),
    }
}

/// The request that has the attached ferry-remote mirror the folder and type the files'
/// paths on the host into the session.
pub fn paste_request(names: &[String]) -> Vec<u8> {
    format!("\x1b]6974;paste;{}\x07", names.join(";")).into_bytes()
}

/// The request that has the attached ferry-remote mirror the folder.
pub fn sync_request() -> Vec<u8> {
    b"\x1b]6974;sync\x07".to_vec()
}

/// The files' paths on the host for the shell's command line, where `~` is the home directory.
pub fn shell_paths(names: &[String]) -> String {
    host_paths(names).join(" ")
}

/// The files' paths on this computer, for a local session's command line: quoted when the
/// folder's path needs it (single quotes, which bash, zsh, fish and PowerShell all take).
pub fn local_paths(names: &[String]) -> Vec<String> {
    local_paths_in(&dir(), names)
}

pub(crate) fn local_paths_in(dir: &Path, names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| {
            let path = dir.join(name).to_string_lossy().into_owned();
            let plain = path.chars().all(|c| {
                c.is_alphanumeric() || matches!(c, '/' | '\\' | '.' | '-' | '_' | ':' | '~')
            });
            if plain {
                path
            } else {
                format!("'{}'", path.replace('\'', "'\\''"))
            }
        })
        .collect()
}

/// The files' paths on the host, one per file, as [`shell_paths`] has them.
pub fn host_paths(names: &[String]) -> Vec<String> {
    names
        .iter()
        .map(|name| format!("~/.ferry-remote/clipboard/{name}"))
        .collect()
}

#[cfg(test)]
#[path = "remote_clipboard_tests.rs"]
mod tests;
