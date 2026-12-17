//! The outbox: files that programs on this host send to the user's computers with
//! `ferry-remote send`, waiting here until each device they are for has fetched them.
//!
//! An item is a folder in `~/.ferry-remote/outbox/`: `item.json` (an [`Item`]), `data` (the
//! contents, a tar archive for a directory), and an empty `got-DEVICE` for each device that has
//! it. `send` builds it in `.ID.part/` and renames it into place, so an item is whole or absent.
//!
//! The daemon only says that something waits: `send` asks it which receiving devices are
//! attached ([`Request::Receivers`]) and then tells them ([`Request::OutboxChanged`]). The
//! attached client fetches over an SSH connection of its own, running `ferry-remote
//! outbox-fetch` here (see [`serve_fetch`] and [`crate::inbox`]).

use std::collections::HashSet;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{bail, Context as _, Result};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

use crate::daemon::home_dir;
use crate::protocol::{Request, ServerMessage};
use crate::visitors::{self, Visitor};

/// The folder's name in the worker's directory on the host.
pub const DIR_NAME: &str = "outbox";

/// The largest item, and the most the items waiting may hold in all.
pub const MAX_ITEM_BYTES: u64 = 20 << 20;
pub const MAX_QUEUE_BYTES: u64 = 50 << 20;

/// How long an item waits for its devices.
const KEEP_SECS: u64 = 7 * 24 * 3600;
/// Overrides [`KEEP_SECS`], for tests.
const KEEP_SECS_ENV: &str = "FERRY_REMOTE_OUTBOX_KEEP_SECS";
/// Folders of sends that never finished are removed after this long.
const PART_KEEP_SECS: u64 = 3600;

/// The longest note kept, in characters.
pub const MAX_NOTE_CHARS: usize = 500;
/// The longest item name, in bytes.
const MAX_NAME_BYTES: usize = 200;

/// The environment variable naming the session a shell runs in (set for sessions' shells).
const SESSION_ENV: &str = "FERRY_REMOTE_SESSION";

const ITEM_FILE: &str = "item.json";
const DATA_FILE: &str = "data";
const GOT_PREFIX: &str = "got-";

/// A file waiting to be fetched.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Item {
    pub version: u32,
    pub id: String,
    /// A usable file name (see [`usable_name`]).
    pub name: String,
    pub size: u64,
    /// The SHA-256 of `data`, in hex.
    pub sha256: String,
    #[serde(default)]
    pub note: Option<String>,
    /// The session of the program that sent it, if any.
    #[serde(default)]
    pub session: Option<String>,
    pub created_unix: u64,
    /// `data` is a tar archive of a directory.
    #[serde(default)]
    pub directory: bool,
    /// The ids of the devices it is for.
    pub targets: Vec<String>,
}

/// The outbox folder on this host.
pub fn host_dir() -> Result<PathBuf> {
    Ok(home_dir()?.join(".ferry-remote").join(DIR_NAME))
}

/// Whether `id` can stand for a device here: it goes into file names.
pub fn is_usable_device_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 64
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

/// `name` made into a plain file name that stays inside a folder: characters that are not
/// allowed in file names somewhere become `_`, leading dots go, and it is shortened to
/// [`MAX_NAME_BYTES`] keeping the extension.
pub fn usable_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| {
            if c.is_control() || matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|') {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = replaced.trim_start_matches('.').trim();
    let mut name = if trimmed.is_empty() {
        "file".to_owned()
    } else {
        trimmed.to_owned()
    };
    if name.len() > MAX_NAME_BYTES {
        let extension = Path::new(&name)
            .extension()
            .and_then(|extension| extension.to_str())
            .filter(|extension| extension.len() <= 16)
            .map(|extension| format!(".{extension}"))
            .unwrap_or_default();
        let mut stem_end = MAX_NAME_BYTES - extension.len();
        while !name.is_char_boundary(stem_end) {
            stem_end -= 1;
        }
        name = format!("{}{extension}", &name[..stem_end]);
    }
    name
}

/// `note` cut to [`MAX_NOTE_CHARS`].
pub fn cut_note(note: &str) -> String {
    note.chars().take(MAX_NOTE_CHARS).collect()
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or_default()
}

fn keep_secs() -> u64 {
    std::env::var(KEEP_SECS_ENV)
        .ok()
        .and_then(|secs| secs.parse().ok())
        .unwrap_or(KEEP_SECS)
}

fn random_id() -> String {
    let mut bytes = [0u8; 8];
    getrandom::getrandom(&mut bytes).expect("random bytes");
    hex(&bytes)
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

pub(crate) fn human_size(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes / 1024),
        _ => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
    }
}

/// Writes through to `inner`, hashing and counting, and fails once more than `limit` bytes
/// went through.
struct HashingWriter<W> {
    inner: W,
    hasher: Sha256,
    written: u64,
    limit: u64,
}

impl<W: Write> Write for HashingWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.written + buf.len() as u64 > self.limit {
            return Err(io::Error::other(TooLarge));
        }
        let written = self.inner.write(buf)?;
        self.hasher.update(&buf[..written]);
        self.written += written as u64;
        Ok(written)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.inner.flush()
    }
}

#[derive(Debug)]
struct TooLarge;

impl std::fmt::Display for TooLarge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "too large")
    }
}

impl std::error::Error for TooLarge {}

fn is_too_large(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        cause.downcast_ref::<TooLarge>().is_some()
            || cause
                .downcast_ref::<io::Error>()
                .and_then(|error| error.get_ref())
                .is_some_and(|inner| inner.is::<TooLarge>())
    })
}

/// An item built in its `.part` folder, not yet in place.
#[derive(Debug)]
pub(crate) struct Staged {
    part: PathBuf,
    pub(crate) item: Item,
}

/// What to queue besides the files.
#[derive(Clone, Debug, Default)]
pub(crate) struct Details {
    pub(crate) note: Option<String>,
    pub(crate) session: Option<String>,
    pub(crate) targets: Vec<String>,
}

/// Copies `path` (archived, for a directory) into a new `.part` folder in `dir`, refusing more
/// than `limit` bytes.
pub(crate) fn stage(dir: &Path, path: &Path, details: &Details, limit: u64) -> Result<Staged> {
    let metadata = fs::metadata(path).with_context(|| format!("cannot read {}", path.display()))?;
    let directory = metadata.is_dir();
    let base = path
        .file_name()
        .map(|name| name.to_string_lossy().into_owned())
        .or_else(|| {
            // `.` or a path ending in `..`: name it after the directory it stands for.
            fs::canonicalize(path).ok().and_then(|path| {
                path.file_name()
                    .map(|name| name.to_string_lossy().into_owned())
            })
        })
        .unwrap_or_else(|| "file".to_owned());
    let name = usable_name(&if directory {
        format!("{base}.tar")
    } else {
        base
    });
    if !directory && metadata.len() > limit {
        bail!(too_large(path, Some(metadata.len()), limit));
    }
    fs::create_dir_all(dir).with_context(|| format!("could not create {}", dir.display()))?;
    let id = random_id();
    let part = dir.join(format!(".{id}.part"));
    fs::create_dir(&part).with_context(|| format!("could not create {}", part.display()))?;
    let result = (|| -> Result<Item> {
        let data = fs::File::create(part.join(DATA_FILE))?;
        let mut writer = HashingWriter {
            inner: io::BufWriter::new(data),
            hasher: Sha256::new(),
            written: 0,
            limit,
        };
        if directory {
            let mut archive = tar::Builder::new(&mut writer);
            archive.follow_symlinks(false);
            archive.mode(tar::HeaderMode::Complete);
            let root = name.trim_end_matches(".tar");
            archive
                .append_dir_all(root, path)
                .with_context(|| format!("could not archive {}", path.display()))?;
            archive.finish()?;
        } else {
            let mut file =
                fs::File::open(path).with_context(|| format!("cannot read {}", path.display()))?;
            io::copy(&mut file, &mut writer)
                .with_context(|| format!("cannot read {}", path.display()))?;
        }
        writer.flush()?;
        let size = writer.written;
        let sha256 = hex(&writer.hasher.finalize());
        let item = Item {
            version: 1,
            id: id.clone(),
            name: name.clone(),
            size,
            sha256,
            note: details.note.as_deref().map(cut_note),
            session: details.session.clone(),
            created_unix: unix_now(),
            directory,
            targets: details.targets.clone(),
        };
        fs::write(part.join(ITEM_FILE), serde_json::to_vec_pretty(&item)?)?;
        Ok(item)
    })();
    match result {
        Ok(item) => Ok(Staged { part, item }),
        Err(error) => {
            let _ = fs::remove_dir_all(&part);
            if is_too_large(&error) {
                bail!(too_large(path, None, limit));
            }
            Err(error)
        }
    }
}

fn too_large(path: &Path, size: Option<u64>, limit: u64) -> String {
    let what = match size {
        Some(size) => format!("{} is {}", path.display(), human_size(size)),
        None => format!(
            "{} comes to more than {}",
            path.display(),
            human_size(limit)
        ),
    };
    if limit < MAX_ITEM_BYTES {
        format!(
            "{what}: only {} of the {} this host's outbox holds is free",
            human_size(limit),
            human_size(MAX_QUEUE_BYTES)
        )
    } else {
        format!(
            "{what}: a file sent can be at most {}",
            human_size(MAX_ITEM_BYTES)
        )
    }
}

impl Staged {
    /// Puts the item in place, where it can be fetched.
    pub(crate) fn commit(self, dir: &Path) -> Result<Item> {
        fs::rename(&self.part, dir.join(&self.item.id))
            .with_context(|| format!("could not queue {}", self.item.name))?;
        Ok(self.item)
    }

    pub(crate) fn discard(self) {
        let _ = fs::remove_dir_all(&self.part);
    }
}

/// An item in place, with the devices that have it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Waiting {
    pub(crate) item: Item,
    pub(crate) got: HashSet<String>,
}

impl Waiting {
    fn is_done(&self) -> bool {
        self.item
            .targets
            .iter()
            .all(|device| self.got.contains(device))
    }

    pub(crate) fn waits_for(&self, device: &str) -> bool {
        self.item.targets.iter().any(|target| target == device) && !self.got.contains(device)
    }
}

fn read_item(folder: &Path) -> Option<Waiting> {
    let item: Item = serde_json::from_slice(&fs::read(folder.join(ITEM_FILE)).ok()?).ok()?;
    let got = fs::read_dir(folder)
        .ok()?
        .flatten()
        .filter_map(|entry| {
            entry
                .file_name()
                .to_str()?
                .strip_prefix(GOT_PREFIX)
                .map(str::to_owned)
        })
        .collect();
    Some(Waiting { item, got })
}

/// The items in place in `dir`, oldest first.
pub(crate) fn waiting(dir: &Path) -> Vec<Waiting> {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut items: Vec<Waiting> = read_dir
        .flatten()
        .filter(|entry| !entry.file_name().to_string_lossy().starts_with('.'))
        .filter_map(|entry| read_item(&entry.path()))
        .collect();
    items.sort_by(|a, b| (a.item.created_unix, &a.item.id).cmp(&(b.item.created_unix, &b.item.id)));
    items
}

/// How many bytes the items in `dir` hold.
fn queued_bytes(dir: &Path) -> u64 {
    waiting(dir).iter().map(|waiting| waiting.item.size).sum()
}

fn age_secs(path: &Path, now: SystemTime) -> u64 {
    fs::metadata(path)
        .and_then(|metadata| metadata.modified())
        .ok()
        .and_then(|modified| now.duration_since(modified).ok())
        .map(|age| age.as_secs())
        .unwrap_or_default()
}

/// Removes what no longer needs to wait: items every device has, items past their time, and
/// what sends that did not finish left behind.
pub(crate) fn prune(dir: &Path, now_unix: u64, keep_secs: u64) {
    let Ok(read_dir) = fs::read_dir(dir) else {
        return;
    };
    let now = UNIX_EPOCH + Duration::from_secs(now_unix);
    for entry in read_dir.flatten() {
        let path = entry.path();
        let name = entry.file_name().to_string_lossy().into_owned();
        if name.starts_with('.') {
            if age_secs(&path, now) > PART_KEEP_SECS {
                let _ = fs::remove_dir_all(&path);
            }
            continue;
        }
        let remove = match read_item(&path) {
            Some(waiting) => {
                waiting.is_done() || now_unix.saturating_sub(waiting.item.created_unix) >= keep_secs
            }
            None => age_secs(&path, now) > PART_KEEP_SECS,
        };
        if remove {
            let _ = fs::remove_dir_all(&path);
        }
    }
}

/// The devices here that can receive files, most recently seen first.
fn receivers(visitors: &[Visitor]) -> Vec<&Visitor> {
    visitors
        .iter()
        .filter(|visitor| {
            visitor.inbox
                && visitor
                    .device_id
                    .as_deref()
                    .is_some_and(is_usable_device_id)
        })
        .collect()
}

fn device_id(visitor: &Visitor) -> String {
    visitor.device_id.clone().unwrap_or_default()
}

/// The devices to send to (see the inbox's product spec, invariants 10–13): those named in
/// `to`; else those `attached` to the session now; else the one that last attached to
/// `session`; else the one last seen here.
pub(crate) fn choose_targets(
    visitors: &[Visitor],
    attached: &[String],
    session: Option<&str>,
    to: &[String],
) -> Result<Vec<String>> {
    let receivers = receivers(visitors);
    if !to.is_empty() {
        let mut chosen = Vec::new();
        for wanted in to {
            let lower = wanted.to_lowercase();
            let exact: Vec<&&Visitor> = receivers
                .iter()
                .filter(|visitor| visitor.device_id.as_deref() == Some(wanted.as_str()))
                .collect();
            let matches: Vec<&&Visitor> = if exact.is_empty() {
                receivers
                    .iter()
                    .filter(|visitor| {
                        let id = visitor.device_id.as_deref().unwrap_or_default();
                        (wanted.len() >= 4 && id.starts_with(wanted.as_str()))
                            || visitor.hostname.to_lowercase() == lower
                    })
                    .collect()
            } else {
                exact
            };
            match matches.as_slice() {
                [one] => {
                    let id = device_id(one);
                    if !chosen.contains(&id) {
                        chosen.push(id);
                    }
                }
                [] => bail!(
                    "no device here matches {wanted:?}; devices that can receive files:\n{}",
                    describe_candidates(&receivers)
                ),
                several => bail!(
                    "{wanted:?} matches several devices; name one by its id:\n{}",
                    describe_candidates(
                        &several.iter().map(|visitor| **visitor).collect::<Vec<_>>()
                    )
                ),
            }
        }
        return Ok(chosen);
    }
    let attached: Vec<String> = attached
        .iter()
        .filter(|id| is_usable_device_id(id))
        .cloned()
        .collect();
    if !attached.is_empty() {
        let mut unique = Vec::new();
        for id in attached {
            if !unique.contains(&id) {
                unique.push(id);
            }
        }
        return Ok(unique);
    }
    if let Some(session) = session {
        let last = receivers
            .iter()
            .filter_map(|visitor| {
                visitor
                    .sessions
                    .iter()
                    .find(|(name, _)| name == session)
                    .map(|(_, when)| (*when, *visitor))
            })
            .max_by_key(|(when, _)| *when);
        if let Some((_, visitor)) = last {
            return Ok(vec![device_id(visitor)]);
        }
    }
    match receivers
        .iter()
        .max_by_key(|visitor| visitor.last_seen_unix)
    {
        Some(visitor) => Ok(vec![device_id(visitor)]),
        None => bail!(
            "no device can receive files from this host yet: attach to a session here from Ferry \
             (with inbox support) first"
        ),
    }
}

fn describe_candidates(visitors: &[&Visitor]) -> String {
    if visitors.is_empty() {
        return "  (none: attach to a session here from Ferry first)".to_owned();
    }
    visitors
        .iter()
        .map(|visitor| {
            format!(
                "  {}  {}",
                short_id(visitor.device_id.as_deref().unwrap_or_default()),
                visitor.hostname
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn short_id(id: &str) -> &str {
    id.get(..8).unwrap_or(id)
}

fn device_name(visitors: &[Visitor], id: &str) -> String {
    visitors
        .iter()
        .find(|visitor| visitor.device_id.as_deref() == Some(id))
        .map(|visitor| visitor.hostname.clone())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| short_id(id).to_owned())
}

fn ago(secs: u64) -> String {
    match secs {
        0..60 => "just now".to_owned(),
        60..3600 => format!("{} min ago", secs / 60),
        3600..86400 => format!("{} h ago", secs / 3600),
        _ => format!("{} days ago", secs / 86400),
    }
}

/// The receiving devices attached to `session` (any session for `None`), as the daemon says;
/// none when no daemon runs or it is too old to say. Not reaching the daemon from inside a
/// session, which it runs, is an error.
fn attached_receivers(session: Option<&str>) -> Result<Vec<String>> {
    match crate::proxy::ask_daemon(Request::Receivers {
        session: session.map(str::to_owned),
    }) {
        Some(ServerMessage::Receivers(devices)) => Ok(devices),
        // No daemon outside a session, or an older one that does not know about devices.
        _ if session.is_none() || crate::proxy::running_daemon_info().is_some() => Ok(Vec::new()),
        // The daemon runs this session, so something keeps this program from it.
        _ => {
            bail!("could not reach the ferry-remote daemon that runs this session; {SANDBOX_HINT}")
        }
    }
}

/// Added to errors that come from being kept away from the host's ferry-remote files or
/// daemon, which agents' sandboxes do (Codex's default one, for example).
const SANDBOX_HINT: &str = "if this runs in an agent's sandbox, run the command outside the sandbox (for example, approve running it without the sandbox)";

/// Whether this program is kept from writing in the outbox `dir`, as in an agent's sandbox.
fn may_not_write(dir: &Path) -> bool {
    let probe = dir.join(format!(".probe-{}", std::process::id()));
    match fs::create_dir_all(dir).and_then(|()| fs::File::create(&probe)) {
        Ok(_) => {
            let _ = fs::remove_file(&probe);
            false
        }
        Err(error) => matches!(
            error.kind(),
            io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem
        ),
    }
}

fn current_session() -> Option<String> {
    std::env::var(SESSION_ENV)
        .ok()
        .filter(|session| !session.trim().is_empty())
}

#[derive(Debug, Default)]
struct SendArgs {
    paths: Vec<PathBuf>,
    to: Vec<String>,
    note: Option<String>,
    wait: Option<u64>,
    json: bool,
}

fn parse_send(args: &[String]) -> Result<SendArgs> {
    let mut parsed = SendArgs::default();
    let mut rest = args.iter();
    let mut only_paths = false;
    while let Some(arg) = rest.next() {
        if only_paths {
            parsed.paths.push(PathBuf::from(arg));
            continue;
        }
        match arg.as_str() {
            "--" => only_paths = true,
            "--to" => parsed
                .to
                .push(rest.next().context("--to needs a device")?.clone()),
            "--note" => parsed.note = Some(rest.next().context("--note needs a text")?.clone()),
            "--wait" => {
                parsed.wait = Some(
                    rest.next()
                        .context("--wait needs a number of seconds")?
                        .parse()
                        .context("--wait needs a number of seconds")?,
                )
            }
            "--json" => parsed.json = true,
            other if other.starts_with("--") => bail!("unknown option {other}"),
            path => parsed.paths.push(PathBuf::from(path)),
        }
    }
    if parsed.paths.is_empty() {
        bail!("nothing to send: name one or more files or directories");
    }
    Ok(parsed)
}

pub const SEND_USAGE: &str = "\
Usage: ferry-remote send [--to DEVICE]... [--note TEXT] [--wait SECONDS] [--json] PATH...

Sends files (a directory goes as a .tar archive) to the inbox of the user's Ferry, over the
user's own SSH connection. Without --to they go to the Ferry devices attached to this session
now, else to the one that used it last. Files wait on this host for up to 7 days until the
device attaches. At most 20 MB per file and 50 MB waiting in all.

  --to DEVICE      a device from `ferry-remote devices` (id, id prefix or name); repeatable
  --note TEXT      a note shown with the files in the inbox
  --wait SECONDS   wait until every device has the files; exit 3 if some still wait
  --json           print the result as JSON

Exit codes: 0 sent or queued, 1 error (nothing queued), 2 usage, 3 --wait ran out.
In a session where `ferry-remote` is not found, run `$FERRY_REMOTE_BIN send ...` instead.
";

/// `ferry-remote send`. See [`SEND_USAGE`]. Errors exit with 1, having queued nothing.
pub fn run_send(args: &[String]) -> Result<i32> {
    send(args).or_else(|error| {
        eprintln!("ferry-remote send: {error:#}");
        Ok(1)
    })
}

fn send(args: &[String]) -> Result<i32> {
    if args.iter().any(|arg| arg == "--help" || arg == "-h") {
        print!("{SEND_USAGE}");
        return Ok(0);
    }
    let args = match parse_send(args) {
        Ok(args) => args,
        Err(error) => {
            eprintln!("ferry-remote send: {error:#}\n\n{SEND_USAGE}");
            return Ok(2);
        }
    };
    let dir = host_dir()?;
    prune(&dir, unix_now(), keep_secs());
    let session = current_session();
    let visitors = visitors::load();
    let attached = if args.to.is_empty() {
        match session.as_deref() {
            Some(session) => attached_receivers(Some(session))?,
            None => Vec::new(),
        }
    } else {
        Vec::new()
    };
    let targets = choose_targets(&visitors, &attached, session.as_deref(), &args.to)?;
    let details = Details {
        note: args.note.clone(),
        session: session.clone(),
        targets: targets.clone(),
    };

    let items = queue(&dir, &args.paths, &details)?;

    let told = match crate::proxy::ask_daemon(Request::OutboxChanged {
        devices: targets.clone(),
    }) {
        Some(ServerMessage::Receivers(devices)) => devices,
        _ => Vec::new(),
    };
    report_sent(&items, &targets, &told, &visitors, args.json);

    let Some(wait) = args.wait else {
        return Ok(0);
    };
    let deadline = Instant::now() + Duration::from_secs(wait);
    loop {
        let missing = undelivered(&dir, &items);
        if missing.is_empty() {
            if !args.json {
                println!("delivered: every device has the files");
            }
            return Ok(0);
        }
        if Instant::now() >= deadline {
            if !args.json {
                for (name, device) in missing {
                    println!(
                        "still waiting: {name} for {}",
                        device_name(&visitors, &device)
                    );
                }
            }
            return Ok(3);
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Puts `paths` in the outbox `dir`, all or none: every one is staged and checked against the
/// limits before any is put in place.
pub(crate) fn queue(dir: &Path, paths: &[PathBuf], details: &Details) -> Result<Vec<Item>> {
    let mut room = MAX_QUEUE_BYTES.saturating_sub(queued_bytes(dir));
    let mut staged: Vec<Staged> = Vec::new();
    for path in paths {
        match stage(dir, path, details, MAX_ITEM_BYTES.min(room)) {
            Ok(item) => {
                room -= item.item.size;
                staged.push(item);
            }
            Err(error) => {
                for item in staged {
                    item.discard();
                }
                if may_not_write(dir) {
                    bail!("{error:#}\nnothing was sent; {SANDBOX_HINT}");
                }
                bail!("{error:#}\nnothing was sent");
            }
        }
    }
    staged
        .into_iter()
        .map(|staged| staged.commit(dir))
        .collect()
}

/// The items not yet fetched by all their devices: (name, device) pairs.
fn undelivered(dir: &Path, items: &[Item]) -> Vec<(String, String)> {
    items
        .iter()
        .flat_map(|item| {
            match read_item(&dir.join(&item.id)) {
                // Removed: every device has it (an item does not expire this soon).
                None => Vec::new(),
                Some(waiting) => waiting
                    .item
                    .targets
                    .iter()
                    .filter(|device| !waiting.got.contains(*device))
                    .map(|device| (item.name.clone(), device.clone()))
                    .collect(),
            }
        })
        .collect()
}

#[derive(Serialize)]
struct SentJson<'a> {
    items: Vec<SentItemJson<'a>>,
}

#[derive(Serialize)]
struct SentItemJson<'a> {
    id: &'a str,
    name: &'a str,
    size: u64,
    targets: Vec<TargetJson>,
}

#[derive(Serialize)]
struct TargetJson {
    device: String,
    name: String,
    attached: bool,
}

fn report_sent(
    items: &[Item],
    targets: &[String],
    told: &[String],
    visitors: &[Visitor],
    json: bool,
) {
    if json {
        let report = SentJson {
            items: items
                .iter()
                .map(|item| SentItemJson {
                    id: &item.id,
                    name: &item.name,
                    size: item.size,
                    targets: targets
                        .iter()
                        .map(|device| TargetJson {
                            device: device.clone(),
                            name: device_name(visitors, device),
                            attached: told.contains(device),
                        })
                        .collect(),
                })
                .collect(),
        };
        println!(
            "{}",
            serde_json::to_string_pretty(&report).unwrap_or_default()
        );
        return;
    }
    for item in items {
        for device in targets {
            let name = device_name(visitors, device);
            if told.contains(device) {
                println!(
                    "{} ({}): sending to {name} now (attached)",
                    item.name,
                    human_size(item.size)
                );
            } else {
                println!(
                    "{} ({}): queued for {name}, which is not attached now; it gets the file when \
                     it next attaches (kept up to 7 days)",
                    item.name,
                    human_size(item.size)
                );
            }
        }
    }
}

#[derive(Serialize)]
struct DeviceJson {
    id: String,
    name: String,
    attached_to_this_session: bool,
    last_seen_unix: u64,
}

/// `ferry-remote devices`: the devices that can receive files from this host.
pub fn run_devices(args: &[String]) -> Result<i32> {
    devices(args).or_else(|error| {
        eprintln!("ferry-remote devices: {error:#}");
        Ok(1)
    })
}

fn devices(args: &[String]) -> Result<i32> {
    let json = args.iter().any(|arg| arg == "--json");
    let session = current_session();
    let attached = attached_receivers(session.as_deref())?;
    let visitors = visitors::load();
    let now = unix_now();
    let devices: Vec<DeviceJson> = receivers(&visitors)
        .into_iter()
        .map(|visitor| {
            let id = device_id(visitor);
            DeviceJson {
                attached_to_this_session: attached.contains(&id),
                name: visitor.hostname.clone(),
                id,
                last_seen_unix: visitor.last_seen_unix,
            }
        })
        .collect();
    if json {
        println!("{}", serde_json::to_string_pretty(&devices)?);
        return Ok(0);
    }
    if devices.is_empty() {
        println!(
            "no device can receive files from this host yet: attach to a session here from Ferry first"
        );
        return Ok(0);
    }
    let attached_label = if session.is_some() {
        "attached to this session"
    } else {
        "attached"
    };
    for device in devices {
        println!(
            "{}\t{}\t{}\tlast seen {}",
            device.name,
            short_id(&device.id),
            if device.attached_to_this_session {
                attached_label
            } else {
                "-"
            },
            ago(now.saturating_sub(device.last_seen_unix))
        );
    }
    Ok(0)
}

#[derive(Serialize)]
struct WaitingJson<'a> {
    #[serde(flatten)]
    item: &'a Item,
    received_by: Vec<&'a String>,
}

/// `ferry-remote outbox`: the items waiting on this host.
pub fn run_list(args: &[String]) -> Result<i32> {
    let dir = host_dir()?;
    prune(&dir, unix_now(), keep_secs());
    let items = waiting(&dir);
    if args.iter().any(|arg| arg == "--json") {
        let list: Vec<WaitingJson> = items
            .iter()
            .map(|waiting| WaitingJson {
                item: &waiting.item,
                received_by: waiting.got.iter().collect(),
            })
            .collect();
        println!("{}", serde_json::to_string_pretty(&list)?);
        return Ok(0);
    }
    if items.is_empty() {
        println!("nothing waiting");
        return Ok(0);
    }
    let visitors = visitors::load();
    let now = unix_now();
    for waiting in items {
        let item = &waiting.item;
        let devices = item
            .targets
            .iter()
            .map(|device| {
                format!(
                    "{} {}",
                    device_name(&visitors, device),
                    if waiting.got.contains(device) {
                        "(received)"
                    } else {
                        "(waiting)"
                    }
                )
            })
            .collect::<Vec<_>>()
            .join(", ");
        println!(
            "{}\t{}\t{}\tqueued {}\tfor {devices}{}",
            item.name,
            human_size(item.size),
            item.session.as_deref().unwrap_or("(no session)"),
            ago(now.saturating_sub(item.created_unix)),
            item.note
                .as_deref()
                .map(|note| format!("\tnote: {note}"))
                .unwrap_or_default()
        );
    }
    Ok(0)
}

#[derive(Serialize, Deserialize)]
pub(crate) struct FetchHello {
    pub(crate) device: String,
}

/// `ferry-remote outbox-fetch` on the host: hands a device the items waiting for it.
pub fn run_fetch_server() -> Result<i32> {
    let stdin = io::stdin();
    let mut input = BufReader::new(stdin.lock());
    let mut output = io::stdout().lock();
    let dir = host_dir()?;
    prune(&dir, unix_now(), keep_secs());
    serve_fetch(&dir, &mut input, &mut output)?;
    Ok(0)
}

/// The host's side of fetching:
///
/// ```text
/// C: HELLO {"device":"ID"}
/// H: ITEM {Item}   (each item waiting for the device)
/// H: END
/// C: GET ID        H: DATA SIZE, then the bytes
/// C: GOT ID        H: OK          (the device has it)
/// C: BYE
/// ```
pub(crate) fn serve_fetch(
    dir: &Path,
    input: &mut impl BufRead,
    output: &mut impl Write,
) -> Result<()> {
    let line = read_line(input)?;
    let hello: FetchHello = match line.strip_prefix("HELLO ") {
        Some(json) => serde_json::from_str(json).context("bad hello")?,
        None => bail!("unexpected line {line:?}"),
    };
    anyhow::ensure!(is_usable_device_id(&hello.device), "bad device id");
    let device = hello.device;
    let offered: Vec<Item> = waiting(dir)
        .into_iter()
        .filter(|waiting| waiting.waits_for(&device))
        .map(|waiting| waiting.item)
        .collect();
    for item in &offered {
        writeln!(output, "ITEM {}", serde_json::to_string(item)?)?;
    }
    writeln!(output, "END")?;
    output.flush()?;
    loop {
        let Ok(line) = read_line(input) else {
            return Ok(());
        };
        if line == "BYE" {
            return Ok(());
        }
        if let Some(id) = line.strip_prefix("GET ") {
            let item = offered
                .iter()
                .find(|item| item.id == id)
                .with_context(|| format!("{id:?} was not offered"))?;
            let mut data = fs::File::open(dir.join(&item.id).join(DATA_FILE))?;
            writeln!(output, "DATA {}", item.size)?;
            let copied = io::copy(&mut (&mut data).take(item.size), output)?;
            anyhow::ensure!(
                copied == item.size,
                "{:?} is shorter than queued",
                item.name
            );
            output.flush()?;
        } else if let Some(id) = line.strip_prefix("GOT ") {
            let item = offered
                .iter()
                .find(|item| item.id == id)
                .with_context(|| format!("{id:?} was not offered"))?;
            let folder = dir.join(&item.id);
            if folder.exists() {
                fs::write(folder.join(format!("{GOT_PREFIX}{device}")), b"")?;
                if read_item(&folder).is_some_and(|waiting| waiting.is_done()) {
                    let _ = fs::remove_dir_all(&folder);
                }
            }
            writeln!(output, "OK")?;
            output.flush()?;
        } else {
            bail!("unexpected line {line:?}");
        }
    }
}

pub(crate) fn read_line(input: &mut impl BufRead) -> Result<String> {
    let mut line = String::new();
    anyhow::ensure!(input.read_line(&mut line)? > 0, "the other side stopped");
    Ok(line.trim_end_matches(['\r', '\n']).to_owned())
}

/// The environment variable that names the worker to sessions' shells, for when their startup
/// files set `PATH` from scratch (see [`session_path`]).
pub const BIN_ENV: &str = "FERRY_REMOTE_BIN";

/// The worker's path, for [`BIN_ENV`].
pub(crate) fn worker_bin() -> Option<std::ffi::OsString> {
    std::env::current_exe()
        .ok()
        .map(|path| path.into_os_string())
}

/// `PATH` for sessions' shells: this worker's directory first, so that programs in a session
/// (an agent, say) can run `ferry-remote send` without knowing where the worker is installed.
/// Shells that set `PATH` from scratch in their startup files lose it; [`BIN_ENV`] stays.
pub(crate) fn session_path() -> Option<std::ffi::OsString> {
    let dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let mut paths = vec![dir.clone()];
    if let Some(path) = std::env::var_os("PATH") {
        paths.extend(std::env::split_paths(&path).filter(|path| *path != dir));
    }
    std::env::join_paths(paths).ok()
}

/// Clean-up for the daemon's idle loop.
pub(crate) fn prune_host() {
    if let Ok(dir) = host_dir() {
        prune(&dir, unix_now(), keep_secs());
    }
}

#[cfg(test)]
#[path = "outbox_tests.rs"]
mod tests;
