//! Who has attached to this host's sessions, for the account's device graph:
//! `~/.ferry-remote/clients.json`. The daemon adds to it when a client that says who it is
//! (see [`crate::identity`]) attaches; `ferry-remote status` shows it, and Ferry on this host
//! reports it to the account.

use std::path::PathBuf;
use std::sync::Mutex;

use anyhow::{Context as _, Result};
use serde::{Deserialize, Serialize};

use crate::protocol::ClientIdentity;

pub const FILE_NAME: &str = "clients.json";

/// The most visitors kept, most recent first.
const MAX_VISITORS: usize = 200;
/// Visitors not seen for this long are forgotten.
const MAX_AGE_SECS: u64 = 90 * 24 * 3600;

/// A machine and account that attached to a session here.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Visitor {
    /// What tells visitors apart: their Ferry installation's id, else their machine and login
    /// name, else their host name and login name.
    pub key: String,
    #[serde(default)]
    pub device_id: Option<String>,
    #[serde(default)]
    pub machine_hash: Option<String>,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub username: String,
    /// `ferry` or `cli`.
    #[serde(default)]
    pub app: String,
    pub first_seen_unix: u64,
    pub last_seen_unix: u64,
    #[serde(default)]
    pub attaches: u64,
    /// The visitor receives files sent from this host (see [`crate::outbox`]), as of its last
    /// attach.
    #[serde(default)]
    pub inbox: bool,
    /// The sessions it attached to most recently, with when, most recent first.
    #[serde(default)]
    pub sessions: Vec<(String, u64)>,
}

/// The most sessions remembered for each visitor.
const MAX_SESSIONS: usize = 20;

fn note_session(sessions: &mut Vec<(String, u64)>, session: &str, now: u64) {
    sessions.retain(|(name, _)| name != session);
    sessions.insert(0, (session.to_owned(), now));
    sessions.truncate(MAX_SESSIONS);
}

fn key(identity: &ClientIdentity) -> String {
    match (&identity.device_id, &identity.machine_hash) {
        (Some(id), _) => format!("device:{id}"),
        (None, Some(hash)) => format!("machine:{hash}:{}", identity.username),
        (None, None) => format!(
            "host:{}:{}",
            identity.hostname.to_lowercase(),
            identity.username
        ),
    }
}

/// `visitors` with `identity` seen attaching to `session` at `now`: updated in place, or
/// added; then those seen too long ago are dropped, and the most recent [`MAX_VISITORS`] kept.
pub fn merge(
    mut visitors: Vec<Visitor>,
    identity: &ClientIdentity,
    session: &str,
    now: u64,
) -> Vec<Visitor> {
    let key = key(identity);
    match visitors.iter_mut().find(|visitor| visitor.key == key) {
        Some(visitor) => {
            visitor.last_seen_unix = now;
            visitor.attaches += 1;
            visitor.machine_hash = identity
                .machine_hash
                .clone()
                .or(visitor.machine_hash.take());
            if !identity.hostname.is_empty() {
                visitor.hostname = identity.hostname.clone();
            }
            visitor.app = identity.app.clone();
            visitor.inbox = identity.inbox;
            note_session(&mut visitor.sessions, session, now);
        }
        None => visitors.push(Visitor {
            key,
            device_id: identity.device_id.clone(),
            machine_hash: identity.machine_hash.clone(),
            hostname: identity.hostname.clone(),
            username: identity.username.clone(),
            app: identity.app.clone(),
            first_seen_unix: now,
            last_seen_unix: now,
            attaches: 1,
            inbox: identity.inbox,
            sessions: vec![(session.to_owned(), now)],
        }),
    }
    visitors.retain(|visitor| now.saturating_sub(visitor.last_seen_unix) < MAX_AGE_SECS);
    visitors.sort_by(|a, b| b.last_seen_unix.cmp(&a.last_seen_unix));
    visitors.truncate(MAX_VISITORS);
    visitors
}

pub fn path() -> Result<PathBuf> {
    Ok(crate::daemon::home_dir()?
        .join(".ferry-remote")
        .join(FILE_NAME))
}

/// The visitors recorded here, most recent first.
pub fn load() -> Vec<Visitor> {
    path()
        .ok()
        .and_then(|path| std::fs::read(path).ok())
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Records that `identity` attached to `session` now.
pub fn record(identity: &ClientIdentity, session: &str) -> Result<()> {
    static LOCK: Mutex<()> = Mutex::new(());
    let _guard = LOCK.lock().expect("visitors lock");
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|time| time.as_secs())
        .unwrap_or_default();
    let visitors = merge(load(), identity, session, now);
    let path = path()?;
    let temporary = path.with_extension("json.tmp");
    std::fs::write(&temporary, serde_json::to_vec_pretty(&visitors)?)
        .with_context(|| format!("could not write {}", temporary.display()))?;
    std::fs::rename(&temporary, &path)
        .with_context(|| format!("could not replace {}", path.display()))?;
    Ok(())
}

#[cfg(test)]
#[path = "visitors_tests.rs"]
mod tests;
