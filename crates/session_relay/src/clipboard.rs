//! The account's clipboard in the Supabase project: files pasted into remote sessions, shared
//! by the account's Ferry installations. Each file is a row of `clipboard_items` (name, size,
//! hash, when last used) and an object `<user id>/<name>` in the private `clipboard` bucket.
//! The database keeps each account within its quota; see the backend's migrations.

use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use anyhow::{anyhow, bail, Context as _};
use async_io::Timer;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::backend::{Backend, Method};
use crate::http::{HttpError, HttpMethod, HttpRequest};

/// The storage bucket of the files.
const BUCKET: &str = "clipboard";

const TRANSFER_TIMEOUT: Duration = Duration::from_secs(120);
const MAX_ATTEMPTS: u32 = 3;
const RETRY_DELAY: Duration = Duration::from_millis(500);
/// How many object names one listing of the bucket returns at most.
const LIST_LIMIT: usize = 1000;
/// How often the folder is listed and emptied when removing all of an account's files.
const MAX_LIST_ROUNDS: usize = 5;

/// A file of the account's clipboard.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct ClipboardItem {
    pub name: String,
    pub size: u64,
    pub sha256: String,
    /// When the file was last pasted, as an RFC 3339 time.
    pub last_used: String,
}

impl Backend {
    /// The account's clipboard files.
    pub async fn clipboard_items(&self) -> anyhow::Result<Vec<ClipboardItem>> {
        let rows = self
            .request(
                Method::Get,
                "/rest/v1/clipboard_items?select=name,size,sha256,last_used&order=last_used.desc",
                None,
            )
            .await?;
        serde_json::from_value(rows).context("unexpected list of clipboard files")
    }

    /// Records a file of the account's clipboard, or updates its record; the database refuses
    /// it when the clipboard would grow past its quota.
    pub async fn record_clipboard_item(
        &self,
        name: &str,
        size: u64,
        sha256: &str,
        last_used: &str,
    ) -> anyhow::Result<()> {
        self.request(
            Method::Upsert,
            "/rest/v1/clipboard_items?on_conflict=user_id,name",
            Some(json!({ "name": name, "size": size, "sha256": sha256, "last_used": last_used })),
        )
        .await
        .map(|_| ())
    }

    /// Notes when a file of the account's clipboard was last used.
    pub async fn touch_clipboard_item(&self, name: &str, last_used: &str) -> anyhow::Result<()> {
        self.request(
            Method::Patch,
            &format!("/rest/v1/clipboard_items?name=eq.{}", encode(name)),
            Some(json!({ "last_used": last_used })),
        )
        .await
        .map(|_| ())
    }

    /// Removes files from the account's clipboard: their objects, then their records.
    pub async fn remove_clipboard_items(
        &self,
        user_id: &str,
        names: &[String],
    ) -> anyhow::Result<()> {
        if names.is_empty() {
            return Ok(());
        }
        let prefixes: Vec<String> = names
            .iter()
            .map(|name| format!("{user_id}/{name}"))
            .collect();
        self.storage(
            BUCKET,
            StorageRequest::Delete(json!({ "prefixes": prefixes })),
        )
        .await?;
        let list = names
            .iter()
            .map(|name| format!("\"{}\"", name.replace('"', "")))
            .collect::<Vec<_>>()
            .join(",");
        self.request(
            Method::Delete,
            &format!("/rest/v1/clipboard_items?name=in.({})", encode(&list)),
            None,
        )
        .await
        .map(|_| ())
    }

    /// Deletes every object in the account's clipboard folder, recorded or not (an upload
    /// whose record failed leaves an object without one). Their records stay: they go with
    /// the account.
    pub async fn remove_all_clipboard_objects(&self, user_id: &str) -> anyhow::Result<()> {
        // A listing returns at most `LIST_LIMIT` names; the quota keeps far fewer.
        for _ in 0..MAX_LIST_ROUNDS {
            let names = self.clipboard_object_names(user_id).await?;
            if names.is_empty() {
                break;
            }
            let prefixes: Vec<String> = names
                .iter()
                .map(|name| format!("{user_id}/{name}"))
                .collect();
            self.storage(
                BUCKET,
                StorageRequest::Delete(json!({ "prefixes": prefixes })),
            )
            .await?;
        }
        Ok(())
    }

    /// The names of the objects in the account's clipboard folder.
    async fn clipboard_object_names(&self, user_id: &str) -> anyhow::Result<Vec<String>> {
        let bytes = self
            .storage(
                BUCKET,
                StorageRequest::List(json!({
                    "prefix": user_id,
                    "limit": LIST_LIMIT,
                    "offset": 0,
                })),
            )
            .await?;
        let entries: Vec<Value> =
            serde_json::from_slice(&bytes).context("unexpected list of clipboard objects")?;
        Ok(entries
            .iter()
            .filter_map(|entry| entry.get("name")?.as_str())
            .map(str::to_owned)
            .collect())
    }

    /// Stores the contents of a recorded clipboard file.
    pub async fn upload_clipboard_file(
        &self,
        user_id: &str,
        name: &str,
        data: Vec<u8>,
    ) -> anyhow::Result<()> {
        self.storage(
            BUCKET,
            StorageRequest::Upload {
                path: format!("{user_id}/{}", encode(name)),
                data,
            },
        )
        .await
        .map(|_| ())
    }

    /// The contents of a clipboard file.
    pub async fn download_clipboard_file(
        &self,
        user_id: &str,
        name: &str,
    ) -> anyhow::Result<Vec<u8>> {
        self.storage(
            BUCKET,
            StorageRequest::Download {
                path: format!("{user_id}/{}", encode(name)),
            },
        )
        .await
    }

    /// Makes a request to the storage bucket `bucket`, repeating it a few times when it did not
    /// get through.
    pub(crate) async fn storage(
        &self,
        bucket: &str,
        request: StorageRequest,
    ) -> anyhow::Result<Vec<u8>> {
        let mut attempt = 1;
        loop {
            match self.storage_once(bucket, &request).await {
                Err((true, error)) if attempt < MAX_ATTEMPTS => {
                    log::info!("Retrying a storage request: {error:#}");
                    Timer::after(RETRY_DELAY * attempt).await;
                    attempt += 1;
                }
                Err((_, error)) => return Err(error),
                Ok(bytes) => return Ok(bytes),
            }
        }
    }

    /// One storage request; an error says whether trying again may help.
    async fn storage_once(
        &self,
        bucket: &str,
        request: &StorageRequest,
    ) -> Result<Vec<u8>, (bool, anyhow::Error)> {
        let access_token = (self.access_token)()
            .await
            .map_err(|error| (false, error))?;
        let base = format!("{}/storage/v1/object", self.project_url);
        let mut headers = vec![
            ("apikey", self.api_key.clone()),
            ("Authorization", format!("Bearer {access_token}")),
        ];
        let (method, url, body) = match request {
            StorageRequest::Upload { path, data } => {
                headers.push(("x-upsert", "true".to_owned()));
                headers.push(("Content-Type", "application/octet-stream".to_owned()));
                (
                    HttpMethod::Post,
                    format!("{base}/{bucket}/{path}"),
                    Some(data.clone()),
                )
            }
            StorageRequest::Download { path } => (
                HttpMethod::Get,
                format!("{base}/authenticated/{bucket}/{path}"),
                None,
            ),
            StorageRequest::List(body) => {
                headers.push(("Content-Type", "application/json".to_owned()));
                (
                    HttpMethod::Post,
                    format!("{base}/list/{bucket}"),
                    Some(body.to_string().into_bytes()),
                )
            }
            StorageRequest::Delete(body) => {
                headers.push(("Content-Type", "application/json".to_owned()));
                (
                    HttpMethod::Delete,
                    format!("{base}/{bucket}"),
                    Some(body.to_string().into_bytes()),
                )
            }
        };
        let response = self
            .client
            .send(HttpRequest {
                method,
                url,
                headers,
                body,
                timeout: TRANSFER_TIMEOUT,
            })
            .await
            .map_err(|error| match error {
                HttpError::NotSent(error) => (true, error.context("storage request failed")),
                HttpError::CutShort(error) => (true, error.context("storage response cut short")),
            })?;
        let status = response.status;
        let bytes = response.body;
        if !(200..300).contains(&status) {
            let detail: String = String::from_utf8_lossy(&bytes).chars().take(200).collect();
            let transient = matches!(status, 502..=504);
            return Err((
                transient,
                anyhow!("storage answered with status {status}: {detail}"),
            ));
        }
        Ok(bytes)
    }
}

pub(crate) enum StorageRequest {
    Upload { path: String, data: Vec<u8> },
    Download { path: String },
    List(Value),
    Delete(Value),
}

/// Percent-encodes `text` for a URL path segment or query value.
pub(crate) fn encode(text: &str) -> String {
    let mut encoded = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~') {
            encoded.push(byte as char);
        } else {
            encoded.push_str(&format!("%{byte:02X}"));
        }
    }
    encoded
}

/// Checks a name before it goes into a request, as the database would.
pub fn check_name(name: &str) -> anyhow::Result<()> {
    if name.is_empty() || name.starts_with('.') || name.contains(['/', '\\', '"']) {
        bail!("{name:?} is not a clipboard file name");
    }
    Ok(())
}

/// The file in a synced folder that remembers the last sync.
const STATE_FILE: &str = ".sync-state.json";

#[derive(Default, Serialize, Deserialize)]
struct SyncState {
    /// The account the folder was last synced with.
    user_id: Option<String>,
    /// The files in the account's clipboard after the last sync.
    synced: Vec<String>,
}

/// A file in the folder.
struct LocalFile {
    used: SystemTime,
}

fn local_files(dir: &Path) -> HashMap<String, LocalFile> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return HashMap::new();
    };
    read_dir
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let metadata = entry.metadata().ok()?;
            (metadata.is_file() && check_name(&name).is_ok()).then(|| {
                (
                    name,
                    LocalFile {
                        used: metadata.modified().unwrap_or(SystemTime::UNIX_EPOCH),
                    },
                )
            })
        })
        .collect()
}

fn read_state(dir: &Path) -> SyncState {
    fs::read(dir.join(STATE_FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

fn write_state(dir: &Path, state: &SyncState) {
    if let Ok(bytes) = serde_json::to_vec(state) {
        let _ = fs::write(dir.join(STATE_FILE), bytes);
    }
}

pub fn set_used(path: &Path, used: SystemTime) {
    let _ = fs::File::options()
        .append(true)
        .open(path)
        .and_then(|file| file.set_modified(used));
}

fn parse_time(time: &str) -> SystemTime {
    DateTime::parse_from_rfc3339(time)
        .map(SystemTime::from)
        .unwrap_or(SystemTime::UNIX_EPOCH)
}

fn format_time(time: SystemTime) -> String {
    DateTime::<Utc>::from(time).to_rfc3339()
}

fn sha256_hex(data: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(data)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Whether `a` is later than `b` by more than the clocks may disagree.
fn later(a: SystemTime, b: SystemTime) -> bool {
    a.duration_since(b)
        .is_ok_and(|by| by > Duration::from_secs(2))
}

/// Syncs the folder `dir` with the account's clipboard: downloads the files added elsewhere,
/// removes those removed elsewhere, uploads those added here (removing the account's least
/// recently used files first when they would not fit in `max_total_bytes`), and carries over
/// when each file was last used, which is a file's modification time here. Which files were in
/// the account's clipboard at the last sync is kept in the folder, so that a file missing from
/// the account was removed there rather than added here. Returns whether files were added to
/// or removed from the folder.
pub async fn sync_folder(
    backend: &Backend,
    user_id: &str,
    dir: &Path,
    max_total_bytes: u64,
) -> anyhow::Result<bool> {
    fs::create_dir_all(dir)?;
    let mut state = read_state(dir);
    let mut changed = false;
    // The folder of another account is not this account's to share.
    if state
        .user_id
        .as_deref()
        .is_some_and(|previous| previous != user_id)
    {
        for name in local_files(dir).into_keys() {
            let _ = fs::remove_file(dir.join(name));
        }
        state = SyncState::default();
        changed = true;
    }
    let synced: HashSet<String> = state.synced.iter().cloned().collect();
    let mut remote: HashMap<String, ClipboardItem> = backend
        .clipboard_items()
        .await?
        .into_iter()
        .map(|item| (item.name.clone(), item))
        .collect();
    let mut local = local_files(dir);

    // Removed elsewhere since the last sync.
    for name in local.keys().cloned().collect::<Vec<_>>() {
        if !remote.contains_key(&name) && synced.contains(&name) {
            let _ = fs::remove_file(dir.join(&name));
            local.remove(&name);
            changed = true;
        }
    }

    // Added here: upload, making room in the account's clipboard first.
    let mut new_here: Vec<(String, SystemTime)> = local
        .iter()
        .filter(|(name, _)| !remote.contains_key(*name))
        .map(|(name, file)| (name.clone(), file.used))
        .collect();
    new_here.sort_by_key(|(_, used)| *used);
    for (name, used) in new_here {
        let path = dir.join(&name);
        let Ok(data) = fs::read(&path) else {
            continue;
        };
        let size = data.len() as u64;
        let mut total: u64 = remote.values().map(|item| item.size).sum();
        let mut evicted = Vec::new();
        while total + size > max_total_bytes {
            let Some(oldest) = remote
                .values()
                .min_by_key(|item| parse_time(&item.last_used))
                .map(|item| item.name.clone())
            else {
                break;
            };
            if let Some(item) = remote.remove(&oldest) {
                total -= item.size;
            }
            evicted.push(oldest);
        }
        if !evicted.is_empty() {
            backend.remove_clipboard_items(user_id, &evicted).await?;
            for name in &evicted {
                if local.remove(name).is_some() {
                    let _ = fs::remove_file(dir.join(name));
                    changed = true;
                }
            }
        }
        let sha256 = sha256_hex(&data);
        let last_used = format_time(used);
        backend
            .record_clipboard_item(&name, size, &sha256, &last_used)
            .await?;
        backend.upload_clipboard_file(user_id, &name, data).await?;
        remote.insert(
            name.clone(),
            ClipboardItem {
                name,
                size,
                sha256,
                last_used,
            },
        );
    }

    // Added elsewhere: download.
    for item in remote.values() {
        if local.contains_key(&item.name) {
            continue;
        }
        let data = backend.download_clipboard_file(user_id, &item.name).await?;
        let path: PathBuf = dir.join(&item.name);
        let partial = dir.join(format!(".{}.part", item.name));
        fs::write(&partial, &data)?;
        fs::rename(&partial, &path)?;
        set_used(&path, parse_time(&item.last_used));
        local.insert(
            item.name.clone(),
            LocalFile {
                used: parse_time(&item.last_used),
            },
        );
        changed = true;
    }

    // When each file was last used, whichever installation used it.
    for (name, file) in &local {
        let Some(item) = remote.get(name) else {
            continue;
        };
        let remote_used = parse_time(&item.last_used);
        if later(file.used, remote_used) {
            backend
                .touch_clipboard_item(name, &format_time(file.used))
                .await?;
        } else if later(remote_used, file.used) {
            set_used(&dir.join(name), remote_used);
        }
    }

    state.user_id = Some(user_id.to_owned());
    state.synced = remote.keys().cloned().collect();
    write_state(dir, &state);
    Ok(changed)
}

#[cfg(test)]
#[path = "clipboard_tests.rs"]
mod tests;
