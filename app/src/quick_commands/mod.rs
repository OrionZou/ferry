//! Quick commands: short commands that stand for longer ones, per host (see
//! [`remote_hosts::quick_commands`]). [`QuickCommandsModel`] keeps them in
//! `~/.ferry/quick_commands.toml` and expands typed commands; [`view::QuickCommandsModal`] is the
//! table that edits them, opened from the header toolbar.

pub mod view;

use std::path::PathBuf;

use remote_hosts::quick_commands::{QuickCommand, QuickCommands, ShellHost};
use warpui::{AppContext, Entity, ModelContext, SingletonEntity};

use crate::remote_hosts::RemoteHosts;

pub enum QuickCommandsEvent {
    Changed,
}

pub struct QuickCommandsModel {
    path: PathBuf,
    commands: QuickCommands,
    /// Why the file could not be read, if it could not; it is then not overwritten.
    load_error: Option<String>,
    local_hostname: String,
}

impl Entity for QuickCommandsModel {
    type Event = QuickCommandsEvent;
}

impl SingletonEntity for QuickCommandsModel {}

impl QuickCommandsModel {
    pub fn new(_ctx: &mut ModelContext<Self>) -> Self {
        let path = warp_core::paths::warp_home_config_dir()
            .unwrap_or_else(|| dirs::home_dir().unwrap_or_default().join(".ferry"))
            .join("quick_commands.toml");
        let mut model = Self {
            path,
            commands: QuickCommands::default(),
            load_error: None,
            local_hostname: remote_hosts::device::local_hostname(),
        };
        model.reload();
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
