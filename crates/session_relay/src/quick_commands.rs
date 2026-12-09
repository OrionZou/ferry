//! The account's quick commands in the Supabase project, shared by the account's Ferry
//! installations (desktop and iPhone). Each row of `quick_commands` maps a short command on a
//! host to a full command; the host is a host name (or a name the user gave the host), or `*`
//! for every host without a row of its own. The desktop's `Host` (the computer itself) is
//! stored as that computer's host name, which the desktop turns back into `Host`.
//!
//! A sync is a three-way merge of the rows the account had at the last sync (kept by each
//! installation), the installation's rows and the account's rows, so that a row missing on
//! one side was removed there rather than added on the other:
//! - a row changed (or removed) on one side only takes that side's version;
//! - a row changed on both sides takes the account's, unless the account removed it: an edit
//!   is kept over a removal.
//!
//! Rows are matched by name and host, hosts compared without case and without a `.local`
//! suffix. Rows that are not complete yet (no name, a name with spaces, no command) stay on the
//! installation and are not synced.

use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet};

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

use crate::backend::{percent_encode, Backend, Method};

/// A quick command as the account keeps it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CommandRow {
    pub name: String,
    pub host: String,
    pub command: String,
}

/// What a sync leaves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Synced {
    /// The installation's rows, with the account's changes. Its own order is kept; rows new to
    /// it come after.
    pub rows: Vec<CommandRow>,
    /// The account's rows now: what the installation keeps for the next sync.
    pub account: Vec<CommandRow>,
}

/// What a merge asks of the account, and what it leaves.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Merge {
    pub synced: Synced,
    /// Rows to add to the account or change there.
    pub upload: Vec<CommandRow>,
    /// Rows of the account to remove, as they are stored there.
    pub remove: Vec<CommandRow>,
}

/// Which rows are the same quick command: the name, and the host without case or `.local`.
type Key = (String, String);

fn key(row: &CommandRow) -> Key {
    let host = row.host.trim();
    let host = host.strip_suffix(".local").unwrap_or(host).to_lowercase();
    (row.name.trim().to_owned(), host)
}

/// Whether a row is complete enough to sync.
fn is_syncable(row: &CommandRow) -> bool {
    let name = row.name.trim();
    !name.is_empty()
        && !name.contains(char::is_whitespace)
        && !row.host.trim().is_empty()
        && !row.command.trim().is_empty()
}

fn trimmed(row: &CommandRow) -> CommandRow {
    CommandRow {
        name: row.name.trim().to_owned(),
        host: row.host.trim().to_owned(),
        command: row.command.trim().to_owned(),
    }
}

/// The first complete row of each key, in order.
fn by_key(rows: &[CommandRow]) -> (Vec<Key>, HashMap<Key, CommandRow>) {
    let mut order = Vec::new();
    let mut map = HashMap::new();
    for row in rows.iter().filter(|row| is_syncable(row)) {
        if let Entry::Vacant(entry) = map.entry(key(row)) {
            order.push(entry.key().clone());
            entry.insert(trimmed(row));
        }
    }
    (order, map)
}

/// Merges the installation's rows (`local`) with the account's (`remote`), given what the
/// account had at the last sync (`base`; empty before the first one).
pub fn merge(base: &[CommandRow], local: &[CommandRow], remote: &[CommandRow]) -> Merge {
    let (_, base) = by_key(base);
    let (local_order, local_map) = by_key(local);
    let (remote_order, remote_map) = by_key(remote);
    let command = |row: Option<&CommandRow>| row.map(|row| row.command.clone());

    let mut upload = Vec::new();
    let mut remove = Vec::new();
    // What each key ends up as: the row, or `None` when it goes.
    let mut outcome: HashMap<Key, Option<CommandRow>> = HashMap::new();
    let keys = local_order.iter().chain(
        remote_order
            .iter()
            .filter(|key| !local_map.contains_key(*key)),
    );
    for key in keys {
        let l = local_map.get(key);
        let r = remote_map.get(key);
        let (lc, rc, bc) = (command(l), command(r), command(base.get(key)));
        // Changed here only, or on both sides where the account removed it: an edit beats a
        // removal. Changed on both sides otherwise: the account's version.
        let push_local = lc != rc && lc != bc && (rc == bc || r.is_none());
        if push_local {
            match l {
                Some(l) => {
                    upload.push(l.clone());
                    // The account may store it with a host written differently.
                    if let Some(r) = r.filter(|r| r.host != l.host) {
                        remove.push(r.clone());
                    }
                }
                None => remove.extend(r.cloned()),
            }
            outcome.insert(key.clone(), l.cloned());
        } else {
            outcome.insert(key.clone(), if lc == rc { l.cloned() } else { r.cloned() });
        }
    }

    // Further rows of the account for a key it has already are left over from devices that
    // wrote the host differently, and go.
    let mut seen = HashSet::new();
    for row in remote.iter().filter(|row| is_syncable(row)) {
        if !seen.insert(key(row)) {
            remove.push(trimmed(row));
        }
    }

    let mut rows = Vec::new();
    let mut placed = HashSet::new();
    for row in local {
        if !is_syncable(row) {
            rows.push(row.clone());
            continue;
        }
        let key = key(row);
        if !placed.insert(key.clone()) {
            // A second row for the same command, which expansion never reaches: kept as is.
            rows.push(row.clone());
            continue;
        }
        if let Some(Some(merged)) = outcome.get(&key) {
            let mut row = row.clone();
            row.command = merged.command.clone();
            rows.push(row);
        }
    }
    for key in &remote_order {
        if placed.contains(key) {
            continue;
        }
        if let Some(Some(row)) = outcome.get(key) {
            rows.push(row.clone());
        }
    }

    let account = local_order
        .iter()
        .chain(
            remote_order
                .iter()
                .filter(|key| !local_map.contains_key(*key)),
        )
        .filter_map(|key| outcome.get(key).cloned().flatten())
        .collect();
    Merge {
        synced: Synced { rows, account },
        upload,
        remove,
    }
}

impl Backend {
    /// The account's quick commands.
    pub async fn quick_commands(&self) -> anyhow::Result<Vec<CommandRow>> {
        let rows = self
            .request(
                Method::Get,
                "/rest/v1/quick_commands?select=name,host,command&order=created_at.asc,name.asc",
                None,
            )
            .await?;
        serde_json::from_value(rows).context("unexpected list of quick commands")
    }

    /// Adds quick commands to the account or changes them.
    pub async fn upload_quick_commands(&self, rows: &[CommandRow]) -> anyhow::Result<()> {
        if rows.is_empty() {
            return Ok(());
        }
        let body = serde_json::to_value(rows)?;
        self.request(
            Method::Upsert,
            "/rest/v1/quick_commands?on_conflict=user_id,name,host",
            Some(body),
        )
        .await
        .map(|_| ())
    }

    /// Removes a quick command from the account, as it is stored there.
    pub async fn remove_quick_command(&self, row: &CommandRow) -> anyhow::Result<()> {
        self.request(
            Method::Delete,
            &format!(
                "/rest/v1/quick_commands?name=eq.{}&host=eq.{}",
                percent_encode(&row.name),
                percent_encode(&row.host)
            ),
            None,
        )
        .await
        .map(|_| ())
    }
}

/// Syncs an installation's quick commands with the account's: merges them (see [`merge`]),
/// makes the account's changes and returns what the installation should keep.
pub async fn sync(
    backend: &Backend,
    base: &[CommandRow],
    local: &[CommandRow],
) -> anyhow::Result<Synced> {
    let remote = backend.quick_commands().await?;
    let merge = merge(base, local, &remote);
    for row in &merge.remove {
        backend.remove_quick_command(row).await?;
    }
    backend.upload_quick_commands(&merge.upload).await?;
    Ok(merge.synced)
}

#[cfg(test)]
#[path = "quick_commands_tests.rs"]
mod tests;
