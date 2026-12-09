//! Quick commands: short commands that stand for longer ones, per host (see
//! [`remote_hosts::quick_commands`]). [`QuickCommandsModel`] keeps them in
//! `~/.ferry/quick_commands.toml` and expands typed commands; [`view::QuickCommandsModal`] is the
//! table that edits them, opened from the header toolbar. When an account is signed in, the
//! rows are synced with the account's (see [`session_relay::quick_commands`]), so that the
//! account's other computers and its iPhone have them too.

pub mod view;

use std::fs;
use std::path::PathBuf;
use std::time::Duration;

use remote_hosts::quick_commands::{same_host, QuickCommand, QuickCommands, ShellHost, LOCAL_HOST};
use serde::{Deserialize, Serialize};
use session_relay::quick_commands::{sync, CommandRow};
use warpui::r#async::Timer;
use warpui::{AppContext, Entity, ModelContext, SingletonEntity};

use crate::remote_hosts::RemoteHosts;
use crate::terminal::shared_session::relay::relay_access;

/// How often the account's quick commands are checked for changes made elsewhere.
const SYNC_INTERVAL: Duration = Duration::from_secs(60);

pub enum QuickCommandsEvent {
    Changed,
}

pub struct QuickCommandsModel {
    path: PathBuf,
    commands: QuickCommands,
    /// Why the file could not be read, if it could not; it is then not overwritten.
    load_error: Option<String>,
    local_hostname: String,
    /// Where the account's rows at the last sync are kept.
    synced_path: PathBuf,
    /// The table is open: rows change as they are typed, so syncing waits until it closes.
    editing: bool,
    sync_running: bool,
    /// Sync again once the running sync is done.
    sync_again: bool,
}

/// The account's rows at the last sync, and which account they are of.
#[derive(Default, Serialize, Deserialize)]
struct SyncedFile {
    user_id: String,
    rows: Vec<CommandRow>,
}

impl Entity for QuickCommandsModel {
    type Event = QuickCommandsEvent;
}

impl SingletonEntity for QuickCommandsModel {}

impl QuickCommandsModel {
    pub fn new(ctx: &mut ModelContext<Self>) -> Self {
        let dir = warp_core::paths::warp_home_config_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".ferry"));
        let mut model = Self {
            path: dir.join("quick_commands.toml"),
            commands: QuickCommands::default(),
            load_error: None,
            local_hostname: remote_hosts::device::local_hostname(),
            synced_path: dir.join("quick_commands_synced.json"),
            editing: false,
            sync_running: false,
            sync_again: false,
        };
        model.reload();
        Self::schedule_sync(Duration::from_secs(5), ctx);
        model
    }

    /// Reads the file again, for changes made outside the app.
    pub fn reload(&mut self) {
        match QuickCommands::load(&self.path) {
            Ok(commands) => {
                self.commands = commands;
                self.load_error = None;
            }
            Err(error) => {
                log::warn!("Could not read {}: {error}", self.path.display());
                self.load_error = Some(error);
            }
        }
    }

    pub fn rows(&self) -> &[QuickCommand] {
        &self.commands.rows
    }

    pub fn load_error(&self) -> Option<&str> {
        self.load_error.as_deref()
    }

    pub fn path(&self) -> &PathBuf {
        &self.path
    }

    /// Replaces the rows and saves them.
    pub fn set_rows(&mut self, rows: Vec<QuickCommand>, ctx: &mut ModelContext<Self>) {
        self.commands.rows = rows;
        if self.load_error.is_some() {
            // Keep a file that could not be read rather than overwrite it with what was shown.
            log::warn!("Not saving quick commands over a file that could not be read");
        } else if let Err(error) = self.commands.save(&self.path) {
            log::warn!("Could not save {}: {error}", self.path.display());
        }
        ctx.emit(QuickCommandsEvent::Changed);
        ctx.notify();
    }

    /// The table opened (`true`) or closed: syncing waits while it is open, and happens when it
    /// closes.
    pub fn set_editing(&mut self, editing: bool, ctx: &mut ModelContext<Self>) {
        let was_editing = self.editing;
        self.editing = editing;
        if was_editing && !editing {
            self.sync(ctx);
        }
    }

    fn schedule_sync(after: Duration, ctx: &mut ModelContext<Self>) {
        ctx.spawn(async move { Timer::after(after).await }, |me, _, ctx| {
            me.sync(ctx);
            Self::schedule_sync(SYNC_INTERVAL, ctx);
        });
    }

    /// Syncs the rows with the signed-in account's now, or once the sync under way is done.
    pub fn sync(&mut self, ctx: &mut ModelContext<Self>) {
        if self.sync_running {
            self.sync_again = true;
            return;
        }
        if self.editing {
            return;
        }
        let Some(access) = relay_access(ctx) else {
            return;
        };
        self.reload();
        if self.load_error.is_some() {
            return;
        }
        let user_id = access.identity.user_id;
        let base = self.read_synced(&user_id);
        let rows = self.commands.rows.clone();
        let local: Vec<CommandRow> = rows.iter().map(|row| self.account_row(row)).collect();
        self.sync_running = true;
        self.sync_again = false;
        let backend = access.backend;
        ctx.spawn(
            async move { sync(&backend, &base, &local).await },
            move |me, result, ctx| {
                me.sync_running = false;
                match result {
                    // Rows changed meanwhile are merged at the next sync; the account's state
                    // is not noted, so that this one's changes are not taken for removals.
                    Ok(_) if me.editing || me.commands.rows != rows => me.sync_again = true,
                    Ok(synced) => {
                        me.write_synced(&SyncedFile {
                            user_id,
                            rows: synced.account,
                        });
                        let synced_rows: Vec<QuickCommand> = synced
                            .rows
                            .into_iter()
                            .map(|row| me.local_row(row))
                            .collect();
                        if synced_rows != me.commands.rows {
                            me.set_rows(synced_rows, ctx);
                        }
                    }
                    Err(error) => log::warn!("Could not sync the quick commands: {error:#}"),
                }
                if me.sync_again && !me.editing {
                    me.sync(ctx);
                }
            },
        );
    }

    /// A row as the account keeps it: `Host` is this computer's host name.
    fn account_row(&self, row: &QuickCommand) -> CommandRow {
        let host = if row.host.trim().eq_ignore_ascii_case(LOCAL_HOST) {
            self.local_hostname.clone()
        } else {
            row.host.clone()
        };
        CommandRow {
            name: row.name.clone(),
            host,
            command: row.command.clone(),
        }
    }

    /// A row of the account as this computer keeps it: its own host name is `Host`.
    fn local_row(&self, row: CommandRow) -> QuickCommand {
        let host = if same_host(&row.host, &self.local_hostname) {
            LOCAL_HOST.to_owned()
        } else {
            row.host
        };
        QuickCommand {
            name: row.name,
            host,
            command: row.command,
        }
    }

    /// The account's rows at the last sync, if that was with `user_id`.
    fn read_synced(&self, user_id: &str) -> Vec<CommandRow> {
        fs::read_to_string(&self.synced_path)
            .ok()
            .and_then(|text| serde_json::from_str::<SyncedFile>(&text).ok())
            .filter(|file| file.user_id == user_id)
            .map(|file| file.rows)
            .unwrap_or_default()
    }

    fn write_synced(&self, file: &SyncedFile) {
        let result = serde_json::to_string(file)
            .map_err(std::io::Error::other)
            .and_then(|text| {
                let temporary = self.synced_path.with_extension("json.tmp");
                fs::write(&temporary, text)?;
                fs::rename(&temporary, &self.synced_path)
            });
        if let Err(error) = result {
            log::warn!("Could not save {}: {error}", self.synced_path.display());
        }
    }

    /// The full command for `input` typed in a shell that reported `hostname`, if `input`
    /// starts with a quick command defined for that host.
    pub fn expand(&self, input: &str, hostname: &str, app: &AppContext) -> Option<String> {
        let empty = Default::default();
        let hostnames = if app.has_singleton_model::<RemoteHosts>() {
            RemoteHosts::as_ref(app).hostnames_by_ssh_name()
        } else {
            &empty
        };
        self.commands.expand(
            input,
            &ShellHost {
                hostname,
                local_hostname: &self.local_hostname,
                hostnames_by_ssh_name: hostnames,
            },
        )
    }
}

/// The full command to run for `command` typed in a shell that reported `hostname`: the quick
/// command's, when `command` is one, else `command` itself.
pub fn expand_typed_command(command: String, hostname: Option<&str>, app: &AppContext) -> String {
    if !app.has_singleton_model::<QuickCommandsModel>() {
        return command;
    }
    let hostname = hostname.unwrap_or_default();
    QuickCommandsModel::as_ref(app)
        .expand(&command, hostname, app)
        .unwrap_or(command)
}
