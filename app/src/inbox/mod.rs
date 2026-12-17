//! The inbox: files that programs on remote hosts sent to this computer with `ferry-remote
//! send`. The ferry-remote client running in a pane fetches them into the inbox folder
//! (`~/.ferry/inbox`, named to it in `FERRY_INBOX_DIR`) as `HOST/SESSION/NAME` and adds a line
//! for each to the folder's `index.jsonl`. This model reads that index, keeps track of what the
//! user has seen, and says when files arrive. See `specs/ferry/inbox`.

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use async_io::Timer;
use serde::Deserialize;
use warpui::{Entity, ModelContext, SingletonEntity};

/// The environment variable naming the inbox folder to ferry-remote.
pub const DIR_ENV: &str = "FERRY_INBOX_DIR";

const INDEX_FILE: &str = "index.jsonl";
/// When the user last opened the inbox, in Unix seconds.
const SEEN_FILE: &str = ".seen";

/// How often the index is checked for changes.
const POLL_INTERVAL: Duration = Duration::from_secs(2);

/// The inbox folder on this computer.
pub fn dir() -> PathBuf {
    warp_core::paths::warp_home_config_dir()
        .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".ferry"))
        .join("inbox")
}

/// A received file, as ferry-remote records it in the index.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct InboxEntry {
    pub id: String,
    /// The file, relative to the inbox folder, with `/` between components.
    pub path: String,
    pub name: String,
    pub size: u64,
    pub host: String,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub note: Option<String>,
    #[serde(default)]
    pub directory: bool,
    #[serde(default)]
    pub sent_unix: u64,
    pub received_unix: u64,
}

impl InboxEntry {
    /// Where it came from: `host / session`.
    pub fn source(&self) -> String {
        match &self.session {
            Some(session) => format!("{} / {session}", self.host),
            None => self.host.clone(),
        }
    }
}

/// The entries of an index, newest first, each id once (the first line for it counts).
pub fn parse_index(text: &str) -> Vec<InboxEntry> {
    let mut seen = HashSet::new();
    let mut entries: Vec<InboxEntry> = text
        .lines()
        .filter_map(|line| serde_json::from_str::<InboxEntry>(line).ok())
        .filter(|entry| is_relative_inside(&entry.path) && seen.insert(entry.id.clone()))
        .collect();
    entries.reverse();
    entries.sort_by(|a, b| b.received_unix.cmp(&a.received_unix));
    entries
}

/// Whether `path` stays inside the inbox folder: relative, without `..`.
fn is_relative_inside(path: &str) -> bool {
    !path.is_empty()
        && !path.starts_with('/')
        && !path.starts_with('\\')
        && !path.contains(':')
        && path
            .split(['/', '\\'])
            .all(|part| !part.is_empty() && part != "." && part != "..")
}

pub enum InboxEvent {
    /// The list or the unread count changed.
    Changed,
    /// Files arrived (newest first).
    Arrived(Vec<InboxEntry>),
}

pub struct Inbox {
    dir: PathBuf,
    /// Received files whose files are still there, newest first.
    entries: Vec<InboxEntry>,
    /// When the user last opened the inbox.
    seen_unix: u64,
    /// The index's length and modification time when last read.
    index_stamp: Option<(u64, SystemTime)>,
    /// The ids read so far, to tell which entries are new.
    known: HashSet<String>,
    loaded: bool,
}

impl Entity for Inbox {
    type Event = InboxEvent;
}

impl SingletonEntity for Inbox {}

impl Inbox {
    pub fn new(ctx: &mut ModelContext<Self>) -> Self {
        let mut inbox = Self::with_dir(dir());
        inbox.refresh(ctx);
        inbox.schedule_poll(ctx);
        inbox
    }

    fn with_dir(dir: PathBuf) -> Self {
        let seen_unix = fs::read_to_string(dir.join(SEEN_FILE))
            .ok()
            .and_then(|text| text.trim().parse().ok())
            .unwrap_or_default();
        Self {
            dir,
            entries: Vec::new(),
            seen_unix,
            index_stamp: None,
            known: HashSet::new(),
            loaded: false,
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    pub fn entries(&self) -> &[InboxEntry] {
        &self.entries
    }

    /// How many files arrived since the user last opened the inbox.
    pub fn unread_count(&self) -> usize {
        self.entries
            .iter()
            .filter(|entry| entry.received_unix > self.seen_unix)
            .count()
    }

    /// When the user last opened the inbox, in Unix seconds.
    pub fn seen_unix(&self) -> u64 {
        self.seen_unix
    }

    pub fn is_unread(&self, entry: &InboxEntry) -> bool {
        entry.received_unix > self.seen_unix
    }

    pub fn path_of(&self, entry: &InboxEntry) -> PathBuf {
        path_in(&self.dir, &entry.path)
    }

    fn schedule_poll(&self, ctx: &mut ModelContext<Self>) {
        ctx.spawn(Timer::after(POLL_INTERVAL), |me, _, ctx| {
            me.refresh(ctx);
            me.schedule_poll(ctx);
        });
    }

    /// Reads the index again if it changed, and drops entries whose files are gone.
    pub fn refresh(&mut self, ctx: &mut ModelContext<Self>) {
        if let Some(arrived) = self.reload() {
            if !arrived.is_empty() {
                ctx.emit(InboxEvent::Arrived(arrived));
            }
            ctx.emit(InboxEvent::Changed);
            ctx.notify();
        }
    }

    /// Reads the index when it changed, or the files when some may be gone. Returns the
    /// entries that are new (none on the first read), or `None` when nothing changed.
    fn reload(&mut self) -> Option<Vec<InboxEntry>> {
        let stamp = fs::metadata(self.dir.join(INDEX_FILE))
            .ok()
            .map(|metadata| (metadata.len(), metadata.modified().unwrap_or(UNIX_EPOCH)));
        if self.loaded && stamp == self.index_stamp {
            // Files deleted outside Ferry leave the list.
            let before = self.entries.len();
            let dir = self.dir.clone();
            self.entries
                .retain(|entry| path_in(&dir, &entry.path).exists());
            return (self.entries.len() != before).then(Vec::new);
        }
        self.index_stamp = stamp;
        let text = fs::read_to_string(self.dir.join(INDEX_FILE)).unwrap_or_default();
        let dir = self.dir.clone();
        let entries: Vec<InboxEntry> = parse_index(&text)
            .into_iter()
            .filter(|entry| path_in(&dir, &entry.path).exists())
            .collect();
        let arrived = if self.loaded {
            entries
                .iter()
                .filter(|entry| !self.known.contains(&entry.id))
                .cloned()
                .collect()
        } else {
            Vec::new()
        };
        self.known
            .extend(entries.iter().map(|entry| entry.id.clone()));
        let changed = !self.loaded || entries != self.entries;
        self.loaded = true;
        self.entries = entries;
        (changed || !arrived.is_empty()).then_some(arrived)
    }

    /// The user opened the inbox: everything in it counts as seen.
    pub fn mark_all_read(&mut self, ctx: &mut ModelContext<Self>) {
        let newest = self
            .entries
            .iter()
            .map(|entry| entry.received_unix)
            .max()
            .unwrap_or_default();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|time| time.as_secs())
            .unwrap_or_default();
        let seen = now.max(newest);
        if self.unread_count() == 0 && self.seen_unix >= newest {
            return;
        }
        self.seen_unix = seen;
        let _ = fs::create_dir_all(&self.dir);
        if let Err(error) = fs::write(self.dir.join(SEEN_FILE), seen.to_string()) {
            log::warn!("Could not save when the inbox was opened: {error}");
        }
        ctx.emit(InboxEvent::Changed);
        ctx.notify();
    }

    /// Deletes the file of the entry `id`.
    pub fn delete(&mut self, id: &str, ctx: &mut ModelContext<Self>) {
        let Some(entry) = self.entries.iter().find(|entry| entry.id == id).cloned() else {
            return;
        };
        let path = self.path_of(&entry);
        if let Err(error) = fs::remove_file(&path) {
            if path.exists() {
                log::warn!("Could not delete {}: {error}", path.display());
                return;
            }
        }
        self.entries.retain(|entry| entry.id != id);
        ctx.emit(InboxEvent::Changed);
        ctx.notify();
    }

    /// The file of the entry `id`.
    pub fn path_for(&self, id: &str) -> Option<PathBuf> {
        self.entries
            .iter()
            .find(|entry| entry.id == id)
            .map(|entry| self.path_of(entry))
    }
}

fn path_in(dir: &Path, relative: &str) -> PathBuf {
    relative
        .split('/')
        .fold(dir.to_path_buf(), |path, part| path.join(part))
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
