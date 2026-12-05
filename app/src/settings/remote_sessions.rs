//! How Ferry connects to remote sessions (ferry-remote) as a client. What this host allows as
//! a remote host is the daemon's: see `crate::settings_view::remote_sessions_page`.

use serde::{Deserialize, Serialize};
use settings::macros::define_settings_group;
use settings::{RespectUserSyncSetting, SupportedPlatforms, SyncToCloud};

/// How a remote session's connection is carried.
#[derive(
    Copy,
    Clone,
    Debug,
    Default,
    PartialEq,
    Eq,
    Serialize,
    Deserialize,
    schemars::JsonSchema,
    settings_value::SettingsValue,
)]
#[schemars(
    description = "How remote sessions connect: over UDP when it gets through (falling back to SSH), or over SSH only.",
    rename_all = "snake_case"
)]
pub enum RemoteTransport {
    /// SSH to connect, then UDP when it gets through.
    #[default]
    Auto,
    /// Stay on the SSH connection (`--no-udp`).
    SshOnly,
}

impl RemoteTransport {
    pub fn label(&self) -> &'static str {
        match self {
            Self::Auto => "Automatic (UDP first)",
            Self::SshOnly => "SSH only",
        }
    }
}

/// How long a restored tab waits for its remote host to come online, at most.
pub const REATTACH_WAIT_CHOICES: [u32; 4] = [30, 90, 300, 900];

define_settings_group!(RemoteSessionSettings, settings: [
    transport: RemoteSessionTransport {
        type: RemoteTransport,
        default: RemoteTransport::Auto,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Globally(RespectUserSyncSetting::Yes),
        private: false,
        toml_path: "remote_sessions.transport",
        description: "How remote sessions connect: UDP when it gets through, or SSH only.",
    },
    auto_install_worker: AutoInstallRemoteWorker {
        type: bool,
        default: true,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Globally(RespectUserSyncSetting::Yes),
        private: false,
        toml_path: "remote_sessions.auto_install_worker",
        description: "Whether Ferry installs or upgrades ferry-remote on remote hosts when it checks them.",
    },
    reattach_on_restart: ReattachRemoteSessionsOnRestart {
        type: bool,
        default: true,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Globally(RespectUserSyncSetting::Yes),
        private: false,
        toml_path: "remote_sessions.reattach_on_restart",
        description: "Whether tabs attached to remote sessions attach to them again when Ferry starts.",
    },
    reattach_wait_secs: RemoteReattachWaitSecs {
        type: u32,
        default: 90,
        supported_platforms: SupportedPlatforms::ALL,
        sync_to_cloud: SyncToCloud::Globally(RespectUserSyncSetting::Yes),
        private: false,
        toml_path: "remote_sessions.reattach_wait_secs",
        description: "How long, in seconds, a restored tab waits for its remote host to come online.",
    },
]);
