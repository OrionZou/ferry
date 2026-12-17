//! The receiving side of the outbox (see [`crate::outbox`]): the client run by Ferry fetches
//! the files waiting on the host for its device and saves them in Ferry's inbox folder, named
//! in `FERRY_INBOX_DIR`, as `HOST/SESSION/NAME`. Each saved file gets a line in the folder's
//! `index.jsonl`, which Ferry reads to show the inbox.

use std::fs::{self, OpenOptions};
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::outbox::{read_line, usable_name, FetchHello, Item, MAX_ITEM_BYTES};
use crate::remote::SshTarget;

/// The environment variable naming the inbox folder on the user's computer.
pub const DIR_ENV: &str = "FERRY_INBOX_DIR";

/// The index of the files received, one JSON [`Entry`] per line.
pub const INDEX_FILE: &str = "index.jsonl";

/// The folder of items sent from outside any session.
pub const NO_SESSION: &str = "(no session)";

const LOCK_FILE: &str = ".lock";

/// The inbox folder this client saves into, when it runs in a Ferry that has one.
pub fn local_dir() -> Option<PathBuf> {
    std::env::var_os(DIR_ENV)
        .filter(|dir| !dir.is_empty())
        .map(PathBuf::from)
}

/// A received file, as recorded in the index.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Entry {
    pub id: String,
    /// The file, relative to the inbox folder, with `/` between components.
    pub path: String,
    pub name: String,
    pub size: u64,
    pub host: String,
    pub session: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub directory: bool,
    pub sent_unix: u64,
    pub received_unix: u64,
}

/// The ids already in the index of `dir`.
fn received_ids(dir: &Path) -> Vec<String> {
    let Ok(file) = fs::File::open(dir.join(INDEX_FILE)) else {
        return Vec::new();
    };
    BufReader::new(file)
        .lines()
        .map_while(|line| line.ok())
        .filter_map(|line| serde_json::from_str::<Entry>(&line).ok())
        .map(|entry| entry.id)
        .collect()
}

/// `name` in `folder` if it is free, else `stem (1).ext`, `stem (2).ext`, ….
fn free_path(folder: &Path, name: &str) -> PathBuf {
    let first = folder.join(name);
    if !first.exists() {
        return first;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, format!(".{extension}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|path| !path.exists())
        .expect("some name is free")
}

/// The inbox's side of fetching (see [`crate::outbox::serve_fetch`]): saves every item the
/// host offers `device` into `dir` under `host` and returns what it saved.
pub(crate) fn fetch(
    dir: &Path,
    host: &str,
    device: &str,
    to_host: &mut impl Write,
    from_host: &mut impl BufRead,
) -> Result<Vec<Entry>> {
    fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    // Fetches by other panes of this Ferry wait, so that nothing is saved twice.
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(dir.join(LOCK_FILE))?;
    lock.lock()?;

    let hello = FetchHello {
        device: device.to_owned(),
    };
    writeln!(to_host, "HELLO {}", serde_json::to_string(&hello)?)?;
    to_host.flush()?;
    let mut offered = Vec::new();
    loop {
        let line = read_line(from_host)?;
        if line == "END" {
            break;
        }
        match line.strip_prefix("ITEM ") {
            Some(json) => offered.push(serde_json::from_str::<Item>(json)?),
            None => bail!("unexpected answer {line:?}"),
        }
    }
    let already = received_ids(dir);
    let mut saved = Vec::new();
    for item in offered {
        if !already.contains(&item.id) {
            if item.size > MAX_ITEM_BYTES {
                // Never sent by `send`; not taken.
                continue;
            }
            writeln!(to_host, "GET {}", item.id)?;
            to_host.flush()?;
            let line = read_line(from_host)?;
            let size: u64 = line
                .strip_prefix("DATA ")
                .and_then(|size| size.parse().ok())
                .with_context(|| format!("unexpected answer {line:?}"))?;
            anyhow::ensure!(size == item.size, "{:?} changed size", item.name);
            let entry = save(dir, host, &item, &mut from_host.by_ref().take(size))?;
            saved.push(entry);
        }
        writeln!(to_host, "GOT {}", item.id)?;
        to_host.flush()?;
        let answer = read_line(from_host)?;
        anyhow::ensure!(answer == "OK", "unexpected answer {answer:?}");
    }
    writeln!(to_host, "BYE")?;
    to_host.flush()?;
    drop(lock);
    Ok(saved)
}

/// Saves `item`, whose bytes `data` yields, and records it in the index.
pub(crate) fn save(dir: &Path, host: &str, item: &Item, data: &mut impl Read) -> Result<Entry> {
    let partial = dir.join(format!(".partial-{}", usable_name(&item.id)));
    let result = (|| -> Result<Entry> {
        let mut file = fs::File::create(&partial)?;
        let mut hasher = Sha256::new();
        let mut buffer = vec![0; 64 << 10];
        let mut received = 0u64;
        loop {
            let read = data.read(&mut buffer)?;
            if read == 0 {
                break;
            }
            hasher.update(&buffer[..read]);
            file.write_all(&buffer[..read])?;
            received += read as u64;
        }
        file.sync_all()?;
        drop(file);
        anyhow::ensure!(
            received == item.size,
            "the transfer of {:?} was cut short",
            item.name
        );
        let sha256: String = hasher
            .finalize()
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        anyhow::ensure!(
            sha256 == item.sha256,
            "{:?} arrived damaged (its SHA-256 differs)",
            item.name
        );

        let host_part = usable_name(host);
        let session_part = item
            .session
            .as_deref()
            .map(usable_name)
            .unwrap_or_else(|| NO_SESSION.to_owned());
        let folder = dir.join(&host_part).join(&session_part);
        fs::create_dir_all(&folder)?;
        let name = usable_name(&item.name);
        let path = free_path(&folder, &name);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            fs::set_permissions(&partial, fs::Permissions::from_mode(0o644))?;
        }
        fs::rename(&partial, &path)?;
        let file_name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or(name);
        let entry = Entry {
            id: item.id.clone(),
            path: format!("{host_part}/{session_part}/{file_name}"),
            name: file_name,
            size: item.size,
            host: host.to_owned(),
            session: item.session.clone(),
            note: item.note.clone(),
            directory: item.directory,
            sent_unix: item.created_unix,
            received_unix: SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|time| time.as_secs())
                .unwrap_or_default(),
        };
        let mut line = serde_json::to_vec(&entry)?;
        line.push(b'\n');
        let mut index = OpenOptions::new()
            .create(true)
            .append(true)
            .open(dir.join(INDEX_FILE))?;
        index.write_all(&line)?;
        Ok(entry)
    })();
    if result.is_err() {
        let _ = fs::remove_file(&partial);
    }
    result
}

/// Fetches the items waiting for `device` on the host over a new SSH connection that runs
/// `command` (the worker's `outbox-fetch` there). Never asks for anything.
pub fn fetch_from_host(
    target: &SshTarget,
    command: &str,
    dir: &Path,
    device: &str,
) -> Result<Vec<Entry>> {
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
        fetch(
            dir,
            &target.destination,
            device,
            &mut to_host,
            &mut from_host,
        )
    })();
    if result.is_err() {
        let _ = child.kill();
    }
    let status = child.wait()?;
    let saved = result?;
    anyhow::ensure!(
        status.success(),
        "the host's outbox-fetch ended with {status}"
    );
    Ok(saved)
}

#[cfg(test)]
#[path = "inbox_tests.rs"]
mod tests;
