//! The clipboard folder: files the user pasted into remote sessions, such as screenshots, kept
//! on every host the user attaches to so that programs there (an AI agent, say) can read them.
//!
//! Ferry keeps the files in a folder on the user's computer (synced with the user's other
//! computers) and names it in `FERRY_CLIPBOARD_DIR`. The attached client mirrors that folder
//! to `~/.ferry-ssh-worker/clipboard/` on the host over an SSH connection of its own, so that
//! large files do not hold up the session: `ferry-ssh-worker clipboard-sync` runs there,
//! receives the list of files, says which it lacks, receives those, and removes the rest.
//!
//! Ferry talks to the attached client through the terminal's input with a private sequence,
//! `ESC ] 6974 ; COMMAND [; ARG]... BEL`, that the client takes out of what it sends on:
//! `sync` mirrors the folder again, and `paste;NAME;...` mirrors it and then types the
//! files' paths on the host into the session, as a paste would.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{bail, Context as _, Result};
use sha2::{Digest, Sha256};

use crate::daemon::home_dir;
use crate::remote::SshTarget;

/// The folder's name in the worker's directory on the host.
pub const DIR_NAME: &str = "clipboard";

/// The largest file mirrored, and the most the folder holds; Ferry keeps to these too.
pub const MAX_FILE_BYTES: u64 = 20 << 20;
pub const MAX_TOTAL_BYTES: u64 = 50 << 20;

/// The environment variable naming the clipboard folder on the user's computer.
pub const DIR_ENV: &str = "FERRY_CLIPBOARD_DIR";

/// The private OSC number of the sequences Ferry sends the client.
const OSC_PREFIX: &[u8] = b"\x1b]6974;";
const BEL: u8 = 0x07;

/// The clipboard folder on this host.
pub fn host_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(".ferry-ssh-worker").join(DIR_NAME))
}

/// Whether `name` can be a file in the folder: a plain name, nothing that reaches outside it.
pub fn is_valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 200
        && name != "."
        && name != ".."
        && !name.starts_with('.')
        && !name.chars().any(|c| {
            c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
}

/// A file in a clipboard folder.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub size: u64,
    /// The SHA-256 of the contents, in hex.
    pub sha256: String,
}

/// The files in `dir` that belong to the clipboard, newest first, within the limits.
pub fn entries(dir: &Path) -> Vec<Entry> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut files: Vec<(std::time::SystemTime, String, u64)> = read_dir
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let metadata = entry.metadata().ok()?;
            (metadata.is_file() && is_valid_name(&name) && metadata.len() <= MAX_FILE_BYTES).then(
                || {
                    let modified = metadata.modified().unwrap_or(std::time::UNIX_EPOCH);
                    (modified, name, metadata.len())
                },
            )
        })
        .collect();
    files.sort_by(|a, b| b.0.cmp(&a.0));
    let mut total = 0;
    let mut result = Vec::new();
    for (_, name, size) in files {
        if total + size > MAX_TOTAL_BYTES {
            continue;
        }
        let Ok(sha256) = file_sha256(&dir.join(&name)) else {
            continue;
        };
        total += size;
        result.push(Entry { name, size, sha256 });
    }
    result
}

fn file_sha256(path: &Path) -> io::Result<String> {
    let mut file = fs::File::open(path)?;
    let mut hasher = Sha256::new();
    io::copy(&mut file, &mut hasher)?;
    Ok(hex(&hasher.finalize()))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

/// `ferry-ssh-worker clipboard` on the host: the folder's files, or with `--dir` the folder,
/// or with `--latest` the newest file's path.
pub fn run_list(args: &[String]) -> Result<i32> {
    let dir = host_dir()?;
    if args.iter().any(|arg| arg == "--dir") {
        println!("{}", dir.display());
        return Ok(0);
    }
    let entries = entries(&dir);
    if args.iter().any(|arg| arg == "--latest") {
        let Some(latest) = entries.first() else {
            bail!("the clipboard folder {} is empty", dir.display());
        };
        println!("{}", dir.join(&latest.name).display());
        return Ok(0);
    }
    for entry in &entries {
        println!(
            "{}\t{}",
            dir.join(&entry.name).display(),
            human_size(entry.size)
        );
    }
    Ok(0)
}

fn human_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// `ferry-ssh-worker clipboard-sync` on the host: makes the folder hold what the client sends.
///
/// The client sends `FILE SIZE SHA256 NAME` lines and `END`. The files not listed are removed,
/// and the host answers `NEED NAME` for each listed file it lacks (or holds other contents
/// of), then `END`. The client sends `DATA SIZE NAME` lines each followed by the file's bytes,
/// then `DONE`, and the host answers `OK`.
pub fn run_sync_server() -> Result<i32> {
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut output = io::stdout().lock();
    serve_sync(&host_dir()?, &mut input, &mut output)?;
    Ok(0)
}

pub(crate) fn serve_sync(
    dir: &Path,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let mut wanted: HashMap<String, (u64, String)> = HashMap::new();
    loop {
        let line = read_line(input)?;
        if line == "END" {
            break;
        }
        let mut parts = line.splitn(4, ' ');
        let (Some("FILE"), Some(size), Some(sha256), Some(name)) =
            (parts.next(), parts.next(), parts.next(), parts.next())
        else {
            bail!("unexpected line {line:?}");
        };
        let size: u64 = size.parse().context("bad size")?;
        if is_valid_name(name) && size <= MAX_FILE_BYTES {
            wanted.insert(name.to_owned(), (size, sha256.to_owned()));
        }
    }
    // What is here and not wanted goes, as do leftovers of interrupted transfers.
    if let Ok(read_dir) = fs::read_dir(dir) {
        for entry in read_dir.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let is_file = entry.metadata().is_ok_and(|metadata| metadata.is_file());
            if is_file && !wanted.contains_key(&name) {
                let _ = fs::remove_file(entry.path());
            }
        }
    }
    let mut needed = HashSet::new();
    for (name, (size, sha256)) in &wanted {
        let path = dir.join(name);
        let same = fs::metadata(&path).is_ok_and(|metadata| metadata.len() == *size)
            && file_sha256(&path).is_ok_and(|actual| actual == *sha256);
        if !same {
            writeln!(output, "NEED {name}")?;
            needed.insert(name.clone());
        }
    }
    writeln!(output, "END")?;
    output.flush()?;
    loop {
        let line = read_line(input)?;
        if line == "DONE" {
            break;
        }
        let mut parts = line.splitn(3, ' ');
        let (Some("DATA"), Some(size), Some(name)) = (parts.next(), parts.next(), parts.next())
        else {
            bail!("unexpected line {line:?}");
        };
        let size: u64 = size.parse().context("bad size")?;
        anyhow::ensure!(
            needed.remove(name) && size <= MAX_FILE_BYTES,
            "unexpected file {name:?}"
        );
        let partial = dir.join(format!(".{name}.{}.part", std::process::id()));
        let mut file = fs::File::create(&partial)?;
        let copied = io::copy(&mut input.by_ref().take(size), &mut file)?;
        drop(file);
        if copied != size {
            let _ = fs::remove_file(&partial);
            bail!("the transfer of {name:?} was cut short");
        }
        fs::rename(&partial, dir.join(name))?;
    }
    writeln!(output, "OK")?;
    output.flush()?;
    Ok(())
}

fn read_line(input: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    anyhow::ensure!(input.read_line(&mut line)? > 0, "the other side stopped");
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// Mirrors the folder `local` to the host over a new SSH connection that runs `command` (the
/// worker's `clipboard-sync` there). Never asks for anything: a host that needs a password
/// for each connection is left out.
pub fn sync_to_host(target: &SshTarget, command: &str, local: &Path) -> Result<()> {
    let entries = entries(local);
    let mut child = target
        .command(
            &["-T", "-o", "BatchMode=yes", "-o", "ConnectTimeout=15"],
            command,
        )
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("could not run {}", target.program))?;
    let result = (|| {
        let mut to_host = child.stdin.take().context("no stdin")?;
        let mut from_host = BufReader::new(child.stdout.take().context("no stdout")?);
        client_sync(local, &entries, &mut to_host, &mut from_host)
    })();
    let status = child.wait()?;
    result?;
    anyhow::ensure!(
        status.success(),
        "the host's clipboard sync ended with {status}"
    );
    Ok(())
}

pub(crate) fn client_sync(
    local: &Path,
    entries: &[Entry],
    to_host: &mut impl Write,
    from_host: &mut impl BufRead,
) -> Result<()> {
    let mut manifest = String::new();
    for entry in entries {
        manifest.push_str(&format!(
            "FILE {} {} {}\n",
            entry.size, entry.sha256, entry.name
        ));
    }
    manifest.push_str("END\n");
    to_host.write_all(manifest.as_bytes())?;
    to_host.flush()?;
    let mut needed = Vec::new();
    loop {
        let line = read_line(from_host)?;
        if line == "END" {
            break;
        }
        match line.strip_prefix("NEED ") {
            Some(name) => needed.push(name.to_owned()),
            None => bail!("unexpected answer {line:?}"),
        }
    }
    for name in needed {
        let Some(entry) = entries.iter().find(|entry| entry.name == name) else {
            bail!("the host asked for {name:?}, which was not offered");
        };
        to_host.write_all(format!("DATA {} {}\n", entry.size, entry.name).as_bytes())?;
        let mut file = fs::File::open(local.join(&entry.name))?.take(entry.size);
        let copied = io::copy(&mut file, to_host)?;
        anyhow::ensure!(
            copied == entry.size,
            "{:?} changed while it was sent",
            entry.name
        );
    }
    to_host.write_all(b"DONE\n")?;
    to_host.flush()?;
    let answer = read_line(from_host)?;
    anyhow::ensure!(answer == "OK", "unexpected answer {answer:?}");
    Ok(())
}

/// What Ferry asked the client for through the terminal's input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// Mirror the folder to the host again.
    Sync,
    /// Mirror the folder, then type the paths of these files on the host into the session.
    Paste(Vec<String>),
}

/// Takes Ferry's requests out of `input`, returning them and what is left. A request is
/// recognized only whole within `input`: Ferry writes each in one piece.
pub fn take_requests(input: &[u8]) -> (Vec<Request>, Vec<u8>) {
    let mut requests = Vec::new();
    let mut rest = Vec::with_capacity(input.len());
    let mut position = 0;
    while position < input.len() {
        let Some(start) = find(&input[position..], OSC_PREFIX).map(|at| position + at) else {
            rest.extend_from_slice(&input[position..]);
            break;
        };
        let body_start = start + OSC_PREFIX.len();
        let Some(end) = input[body_start..].iter().position(|&byte| byte == BEL) else {
            rest.extend_from_slice(&input[position..]);
            break;
        };
        rest.extend_from_slice(&input[position..start]);
        let body = String::from_utf8_lossy(&input[body_start..body_start + end]);
        let mut parts = body.split(';');
        match parts.next() {
            Some("sync") => requests.push(Request::Sync),
            Some("paste") => requests.push(Request::Paste(
                parts
                    .filter(|name| is_valid_name(name))
                    .map(str::to_owned)
                    .collect(),
            )),
            _ => {}
        }
        position = body_start + end + 1;
    }
    (requests, rest)
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

/// The paths of `names` in the clipboard folder of a host whose home directory is `home`,
/// separated by spaces, as typed into the session.
pub fn host_paths(home: &str, is_windows: bool, names: &[String]) -> String {
    let separator = if is_windows { '\\' } else { '/' };
    names
        .iter()
        .map(|name| {
            format!("{home}{separator}.ferry-ssh-worker{separator}{DIR_NAME}{separator}{name}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
#[path = "clipboard_tests.rs"]
mod tests;
