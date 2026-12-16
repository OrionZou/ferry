//! The remote hosts panel: hosts named in `~/.ferry/ssh_config` (which includes
//! `~/.ssh/config`) and the account's other Ferry installations, each checked over SSH and
//! reached with `ferry-remote`: sessions that keep running when the connection drops,
//! shown with Ferry's own terminal.
//!
//! [`RemoteHosts`] is the app-wide model that knows the hosts and their state and reports this
//! installation to the account's device list. [`view::RemoteHostsPanel`] shows it in the left
//! panel.

pub mod pairing;
pub mod view;

use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use async_io::{Async, Timer};
use futures::future::{join_all, select, Either};
use futures::FutureExt as _;
use instant::Instant;
use remote_hosts::command::{
    remote_history_command, worker_attach_command, worker_kill_args, worker_list_args, Target,
};
use remote_hosts::device::{self, DeviceRecord};
use remote_hosts::probe::{self, ProbeFailure, WorkerListing};
use remote_hosts::ssh_config::{self, SshConfig};
use settings::Setting as _;
use warp_core::channel::ChannelState;
use warpui::{AppContext, Entity, ModelContext, SingletonEntity};

use crate::auth::auth_manager::{AuthManager, AuthManagerEvent};
use crate::settings::{RemoteSessionSettings, RemoteTransport};
use crate::terminal::shared_session::relay::relay_access;
use crate::terminal::shell::ShellType;

/// How often this installation tells the account's device list that it is still here.
const REPORT_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// The longest a check of one host may take, connection included.
const PROBE_TIMEOUT: Duration = Duration::from_secs(60);

/// How long to wait for an SSH server to answer at each address of a discovered device.
const ADDRESS_TIMEOUT: Duration = Duration::from_millis(1500);

/// A refresh asked for within this long of the last one is skipped unless forced.
const MIN_REFRESH_INTERVAL: Duration = Duration::from_secs(20);

/// How long after finding a host offline [`RemoteHosts::recheck_host_soon`] checks it again.
const RECHECK_DELAY: Duration = Duration::from_secs(5);

/// Identifies a host in the list across refreshes.
#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum HostKey {
    Alias(String),
    Device(String),
}

impl HostKey {
    /// `device:<id>` or `host:<alias>`, as the account's device links name hosts.
    pub fn parse(text: &str) -> Option<Self> {
        if let Some(id) = text.strip_prefix("device:") {
            Some(Self::Device(id.to_owned()))
        } else {
            text.strip_prefix("host:")
                .map(|alias| Self::Alias(alias.to_owned()))
        }
    }
}

/// Where a host in the list comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HostSource {
    /// `~/.ferry/ssh_config`.
    Ferry,
    /// The user's own SSH configuration, included by Ferry's.
    SshConfig,
    /// Another Ferry installation of the signed-in account.
    Discovered {
        /// When it last reported, as an RFC 3339 timestamp.
        last_seen: Option<String>,
        ssh_listening: bool,
    },
}

#[derive(Clone, Debug)]
pub struct HostEntry {
    pub key: HostKey,
    pub name: String,
    /// Where `ssh` goes, for example `me@192.168.0.5:2222`.
    pub address: String,
    pub source: HostSource,
    kind: EntryKind,
}

#[derive(Clone, Debug)]
enum EntryKind {
    Alias(String),
    Device(DeviceRecord),
}

#[derive(Clone, Debug)]
pub enum HostStatus {
    Checking,
    /// Logging in over SSH works and `ferry-remote` is (or can be put) there.
    Online {
        target: Target,
        listing: WorkerListing,
    },
    Offline(OfflineReason),
}

#[derive(Clone, Debug)]
pub enum OfflineReason {
    /// The check failed. `target` is where a manual `ssh` login would go, when known.
    Probe {
        failure: ProbeFailure,
        target: Option<Target>,
    },
    /// Logged in, but the host has no compatible `ferry-remote` and the local one cannot
    /// run there.
    NoWorker { os: String, arch: String },
    /// The device reported that no SSH server runs on it.
    NoSshServer,
    /// None of the device's addresses answered.
    NoReachableAddress,
    /// `ferry-remote` could not be started on this machine.
    NoLocalWorker,
}

impl HostStatus {
    pub fn is_online(&self) -> bool {
        matches!(self, HostStatus::Online { .. })
    }
}

/// How a terminal attaches to a ferry-remote session of an online host.
pub struct SessionAttach {
    /// The command that attaches, run in a local shell.
    pub command: String,
    /// The shell the command opens remotely, which the terminal sets up for Ferry's blocks;
    /// `None` when it runs as a plain terminal.
    pub remote_shell: Option<ShellType>,
    /// The session already existed and its shell may carry an earlier setup.
    pub was_set_up_before: bool,
    /// What to run in the remote shell once it is set up.
    pub after_setup: Option<String>,
}

pub enum RemoteHostsEvent {
    Changed,
}

pub struct RemoteHosts {
    config_path: PathBuf,
    home: PathBuf,
    device_id: String,
    entries: Vec<HostEntry>,
    statuses: HashMap<HostKey, HostStatus>,
    /// Why the account's devices could not be listed, if they could not.
    devices_error: Option<String>,
    signed_in: bool,
    /// Counts refreshes, so that results of an older one are dropped.
    generation: u64,
    last_refresh: Option<Instant>,
    /// The host names hosts reported, by the name the list shows them under (their SSH name),
    /// kept across runs. Quick commands use them to tell which host a terminal is on.
    hostnames: HashMap<String, String>,
    /// Hosts with a check waiting to run (see [`Self::recheck_host_soon`]).
    rechecks: HashSet<HostKey>,
}

impl Entity for RemoteHosts {
    type Event = RemoteHostsEvent;
}

impl SingletonEntity for RemoteHosts {}

impl RemoteHosts {
    pub fn new(ctx: &mut ModelContext<Self>) -> Self {
        let home = dirs::home_dir().unwrap_or_default();
        let config_path = warp_core::paths::warp_home_config_dir()
            .unwrap_or_else(|| home.join(".ferry"))
            .join("ssh_config");
        let model = Self {
            config_path,
            home,
            device_id: installation_device_id().to_owned(),
            entries: Vec::new(),
            statuses: HashMap::new(),
            devices_error: None,
            signed_in: false,
            generation: 0,
            last_refresh: None,
            hostnames: load_hostnames(),
            rechecks: HashSet::new(),
        };
        ctx.subscribe_to_model(&AuthManager::handle(ctx), |me, _, event, ctx| {
            if let AuthManagerEvent::AuthComplete = event {
                me.report_device(ctx);
            }
        });
        model.schedule_report(ctx);
        model
    }

    pub fn config_path(&self) -> &Path {
        &self.config_path
    }

    /// This installation's id in the account's device list.
    pub fn device_id(&self) -> &str {
        &self.device_id
    }

    pub fn entries(&self) -> &[HostEntry] {
        &self.entries
    }

    pub fn status(&self, key: &HostKey) -> Option<&HostStatus> {
        self.statuses.get(key)
    }

    pub fn devices_error(&self) -> Option<&str> {
        self.devices_error.as_deref()
    }

    pub fn is_signed_in(&self) -> bool {
        self.signed_in
    }

    pub fn is_checking(&self) -> bool {
        self.statuses
            .values()
            .any(|status| matches!(status, HostStatus::Checking))
    }

    /// Creates `~/.ferry/ssh_config` if needed and returns its path.
    pub fn ensure_config_file(&self) -> std::io::Result<&Path> {
        ssh_config::ensure_file(&self.config_path)?;
        Ok(&self.config_path)
    }

    /// Refreshes unless that happened moments ago.
    pub fn refresh_if_stale(&mut self, ctx: &mut ModelContext<Self>) {
        let is_stale = self
            .last_refresh
            .is_none_or(|last| last.elapsed() >= MIN_REFRESH_INTERVAL);
        if is_stale {
            self.refresh(ctx);
        }
    }

    /// Reads the configuration again, lists the account's devices and checks every host.
    pub fn refresh(&mut self, ctx: &mut ModelContext<Self>) {
        self.generation += 1;
        self.last_refresh = Some(Instant::now());
        if let Err(error) = ssh_config::ensure_file(&self.config_path) {
            log::warn!("Could not create {}: {error}", self.config_path.display());
        }

        let config = SshConfig::load(&self.config_path, &self.home);
        let mut entries: Vec<HostEntry> = config
            .hosts()
            .iter()
            .map(|host| {
                let resolved = config.resolve(&host.alias);
                let mut address = resolved.hostname.clone();
                if let Some(user) = &resolved.user {
                    address = format!("{user}@{address}");
                }
                if resolved.port != 22 {
                    address = format!("{address}:{}", resolved.port);
                }
                HostEntry {
                    key: HostKey::Alias(host.alias.clone()),
                    name: host.alias.clone(),
                    address,
                    source: if host.source == self.config_path {
                        HostSource::Ferry
                    } else {
                        HostSource::SshConfig
                    },
                    kind: EntryKind::Alias(host.alias.clone()),
                }
            })
            .collect();

        // Keep devices found last time until the list comes back, so they do not flicker.
        entries.extend(
            self.entries
                .iter()
                .filter(|entry| matches!(entry.kind, EntryKind::Device(_)))
                .cloned(),
        );
        self.set_entries(entries, ctx);

        let generation = self.generation;
        let alias_entries: Vec<HostEntry> = self
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Alias(_)))
            .cloned()
            .collect();
        for entry in alias_entries {
            self.probe(entry, generation, ctx);
        }

        match relay_access(ctx) {
            Some(access) => {
                self.signed_in = true;
                ctx.spawn(
                    async move { access.backend.devices().await },
                    move |me, result, ctx| me.on_devices(result, generation, ctx),
                );
                self.report_device(ctx);
            }
            None => {
                self.signed_in = false;
                self.devices_error = None;
                let entries = self
                    .entries
                    .iter()
                    .filter(|entry| matches!(entry.kind, EntryKind::Alias(_)))
                    .cloned()
                    .collect();
                self.set_entries(entries, ctx);
            }
        }
        ctx.emit(RemoteHostsEvent::Changed);
        ctx.notify();
    }

    fn set_entries(&mut self, entries: Vec<HostEntry>, ctx: &mut ModelContext<Self>) {
        self.statuses
            .retain(|key, _| entries.iter().any(|entry| entry.key == *key));
        self.entries = entries;
        ctx.emit(RemoteHostsEvent::Changed);
    }

    fn on_devices(
        &mut self,
        result: anyhow::Result<Vec<serde_json::Value>>,
        generation: u64,
        ctx: &mut ModelContext<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let rows = match result {
            Ok(rows) => rows,
            Err(error) => {
                log::warn!("Could not list the account's devices: {error:#}");
                self.devices_error = Some(format!("{error:#}"));
                ctx.emit(RemoteHostsEvent::Changed);
                ctx.notify();
                return;
            }
        };
        self.devices_error = None;
        let devices: Vec<DeviceRecord> = rows
            .into_iter()
            .filter_map(|row| match serde_json::from_value(row) {
                Ok(device) => Some(device),
                Err(error) => {
                    log::warn!("Skipping a device record that could not be read: {error}");
                    None
                }
            })
            .filter(|device: &DeviceRecord| device.id != self.device_id)
            .collect();
        let devices = device::dedupe_devices(devices);

        let mut entries: Vec<HostEntry> = self
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Alias(_)))
            .cloned()
            .collect();
        let config = SshConfig::load(&self.config_path, &self.home);
        for device in devices {
            // A device already named in the configuration is listed only once, under its alias.
            let is_configured = config.hosts().iter().any(|host| {
                let hostname = config.resolve(&host.alias).hostname.to_lowercase();
                hostname == device.name.to_lowercase()
                    || hostname == format!("{}.local", device.name.to_lowercase())
                    || device.addresses.contains(&hostname)
            });
            if is_configured {
                continue;
            }
            entries.push(HostEntry {
                key: HostKey::Device(device.id.clone()),
                name: device.name.clone(),
                address: device_address_text(&device),
                source: HostSource::Discovered {
                    last_seen: device.last_seen.clone(),
                    ssh_listening: device.ssh_listening,
                },
                kind: EntryKind::Device(device),
            });
        }
        self.set_entries(entries, ctx);

        let device_entries: Vec<HostEntry> = self
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, EntryKind::Device(_)))
            .cloned()
            .collect();
        for entry in device_entries {
            self.probe(entry, generation, ctx);
        }
        ctx.notify();
    }

    fn probe(&mut self, entry: HostEntry, generation: u64, ctx: &mut ModelContext<Self>) {
        let key = entry.key.clone();
        if let EntryKind::Device(device) = &entry.kind {
            if !device.ssh_listening {
                self.statuses
                    .insert(key, HostStatus::Offline(OfflineReason::NoSshServer));
                return;
            }
        }
        // Keep showing the previous result while checking again, unless there is none.
        self.statuses
            .entry(key.clone())
            .or_insert(HostStatus::Checking);
        let config_path = self.config_path.clone();
        let kind = entry.kind;
        let install = *RemoteSessionSettings::as_ref(ctx)
            .auto_install_worker
            .value();
        ctx.spawn(
            async move { check_host(&config_path, kind, install).await },
            move |me, status, ctx| {
                if generation != me.generation || !me.entries.iter().any(|entry| entry.key == key) {
                    return;
                }
                if let HostStatus::Online { listing, .. } = &status {
                    let name = me
                        .entries
                        .iter()
                        .find(|entry| entry.key == key)
                        .map(|entry| entry.name.clone());
                    if let Some(name) = name.filter(|_| !listing.hostname.is_empty()) {
                        if me.hostnames.get(&name) != Some(&listing.hostname) {
                            me.hostnames.insert(name, listing.hostname.clone());
                            save_hostnames(&me.hostnames);
                        }
                    }
                }
                me.statuses.insert(key, status);
                ctx.emit(RemoteHostsEvent::Changed);
                ctx.notify();
            },
        );
    }

    /// The host names hosts reported, by their SSH name.
    pub fn hostnames_by_ssh_name(&self) -> &HashMap<String, String> {
        &self.hostnames
    }

    /// The SSH names of the hosts in the SSH configuration and in the list, for choosing one.
    pub fn ssh_names(&self) -> Vec<String> {
        let config = SshConfig::load(&self.config_path, &self.home);
        let mut names: Vec<String> = config
            .hosts()
            .iter()
            .map(|host| host.alias.clone())
            .collect();
        names.extend(self.entries.iter().map(|entry| entry.name.clone()));
        names.extend(self.hostnames.keys().cloned());
        names.sort();
        names.dedup();
        names
    }

    /// The host listed under `name`.
    pub fn entry_named(&self, name: &str) -> Option<&HostEntry> {
        self.entries.iter().find(|entry| entry.name == name)
    }

    /// How to attach to the session `session` of the host `key` (starting it when it does not
    /// exist yet), or `None` while the host is not online.
    pub fn session_attach(
        &self,
        key: &HostKey,
        session: &str,
        app: &AppContext,
    ) -> Option<SessionAttach> {
        let Some(HostStatus::Online { target, listing }) = self.status(key) else {
            return None;
        };
        // Typing Ferry's shell setup into a session where a program is running would go to that
        // program, so only a shell waiting at its prompt is set up.
        let existing = listing.session(session);
        let is_busy = existing.is_some_and(|session| session.busy);
        // PowerShell cannot be set up by typing into it, so on Windows hosts only a session
        // whose shell started with Ferry's integration loaded is taken over as set up (one
        // being started is too, once it says so); others run as a plain terminal, with their
        // earlier output replayed on attach.
        let is_integrated = existing.is_some_and(|session| session.integrated);
        let remote_shell = if is_busy {
            None
        } else {
            ShellType::from_name(listing.shell_of(session))
                .filter(|shell| *shell != ShellType::PowerShell || is_integrated)
        };
        // Earlier output replayed on attach would end up in the block that the setup hides, so
        // an existing session set up again shows it with a history command afterwards instead.
        let after_setup = match (existing, remote_shell, &listing.worker) {
            (Some(_), Some(shell), Some(remote_worker)) => Some(remote_history_command(
                remote_worker,
                shell == ShellType::PowerShell,
            )),
            _ => None,
        };
        let command = worker_attach_command(
            &worker_path(),
            &self.config_path,
            target,
            session,
            after_setup.as_ref().map(|_| 0),
            *RemoteSessionSettings::as_ref(app).transport.value() == RemoteTransport::Auto,
        );
        Some(SessionAttach {
            command,
            remote_shell,
            was_set_up_before: existing.is_some(),
            after_setup,
        })
    }

    /// Ends the running session `session` of the online host `key`, then checks the host
    /// again so that its session list shows the change. `done` gets why it failed, if it did.
    pub fn end_session(
        &mut self,
        key: &HostKey,
        session: &str,
        done: impl FnOnce(Result<(), String>, &mut ModelContext<Self>) + 'static,
        ctx: &mut ModelContext<Self>,
    ) {
        let Some(HostStatus::Online { target, .. }) = self.status(key) else {
            done(Err(i18n::tr("The host is not online.").to_owned()), ctx);
            return;
        };
        let args = worker_kill_args(&self.config_path, target, session);
        let key = key.clone();
        ctx.spawn(run_worker_command(args), move |me, result, ctx| {
            done(result, ctx);
            me.check_host_later(&key, Duration::ZERO, ctx);
        });
    }

    /// Checks the host `key` again after `delay`, as after attaching to one of its sessions,
    /// which may have started it.
    pub fn check_host_later(
        &mut self,
        key: &HostKey,
        delay: Duration,
        ctx: &mut ModelContext<Self>,
    ) {
        let key = key.clone();
        ctx.spawn(Timer::after(delay), move |me, _, ctx| {
            let Some(entry) = me.entries.iter().find(|entry| entry.key == key).cloned() else {
                return;
            };
            let generation = me.generation;
            me.probe(entry, generation, ctx);
            ctx.notify();
        });
    }

    /// Checks the host `key` again in a little while, unless such a check is already waiting,
    /// as for restored terminals waiting for an offline host to come back.
    pub fn recheck_host_soon(&mut self, key: &HostKey, ctx: &mut ModelContext<Self>) {
        if !self.rechecks.insert(key.clone()) {
            return;
        }
        let key = key.clone();
        ctx.spawn(Timer::after(RECHECK_DELAY), move |me, _, ctx| {
            me.rechecks.remove(&key);
            let Some(entry) = me.entries.iter().find(|entry| entry.key == key).cloned() else {
                return;
            };
            let generation = me.generation;
            me.probe(entry, generation, ctx);
            ctx.notify();
        });
    }

    fn schedule_report(&self, ctx: &mut ModelContext<Self>) {
        ctx.spawn(Timer::after(Duration::from_secs(10)), |me, _, ctx| {
            me.report_device(ctx);
            me.schedule_next_report(ctx);
        });
    }

    fn schedule_next_report(&self, ctx: &mut ModelContext<Self>) {
        ctx.spawn(Timer::after(REPORT_INTERVAL), |me, _, ctx| {
            me.report_device(ctx);
            me.schedule_next_report(ctx);
        });
    }

    /// The account's device on the machine with `machine_hash` that `username` logs in to.
    fn device_on_machine(&self, machine_hash: &str, username: &str) -> Option<&DeviceRecord> {
        if machine_hash.is_empty() {
            return None;
        }
        self.entries.iter().find_map(|entry| match &entry.kind {
            EntryKind::Device(device)
                if device.machine_hash == machine_hash
                    && (username.is_empty() || device.username == username) =>
            {
                Some(device)
            }
            EntryKind::Device(_) | EntryKind::Alias(_) => None,
        })
    }

    /// The account's device that a host from the SSH configuration is, going by the name the
    /// host gave for itself: only when exactly one device has that name. For hosts that do
    /// not report their machine (workers before 0.5.9 do not).
    fn device_named(&self, hostname: &str) -> Option<&DeviceRecord> {
        let short = |name: &str| name.split('.').next().unwrap_or(name).to_lowercase();
        let wanted = short(hostname);
        if wanted.is_empty() {
            return None;
        }
        let mut matches = self.entries.iter().filter_map(|entry| match &entry.kind {
            EntryKind::Device(device) if short(&device.name) == wanted => Some(device),
            EntryKind::Device(_) | EntryKind::Alias(_) => None,
        });
        let device = matches.next()?;
        matches.next().is_none().then_some(device)
    }

    /// What this installation knows of the hosts it can reach, as rows of `device_links`: the
    /// checked ones, and the keys of every host it lists (checked or not), which keep their
    /// rows.
    fn device_link_rows(&self) -> (Vec<serde_json::Value>, Vec<serde_json::Value>, Vec<String>) {
        let now = chrono::Utc::now().to_rfc3339();
        let mut reachable = Vec::new();
        let mut unreachable = Vec::new();
        let mut keys = Vec::new();
        for entry in &self.entries {
            let target_key = match &entry.key {
                HostKey::Device(id) => format!("device:{id}"),
                HostKey::Alias(alias) => format!("host:{alias}"),
            };
            keys.push(target_key.clone());
            let Some(status) = self.statuses.get(&entry.key) else {
                continue;
            };
            let listing = match status {
                HostStatus::Checking => continue,
                HostStatus::Online { listing, .. } => Some(listing),
                HostStatus::Offline(_) => None,
            };
            let hostname = listing
                .map(|listing| listing.hostname.clone())
                .unwrap_or_default();
            let machine_hash = listing
                .and_then(|listing| listing.machine_hash.clone())
                .unwrap_or_default();
            let (target_device, username, os) = match &entry.kind {
                EntryKind::Device(device) => (
                    Some(device.id.clone()),
                    device.username.clone(),
                    device.os.clone(),
                ),
                EntryKind::Alias(_) => {
                    let user = listing
                        .map(|listing| listing.user.clone())
                        .unwrap_or_default();
                    let device = self
                        .device_on_machine(&machine_hash, &user)
                        .or_else(|| self.device_named(&hostname));
                    (
                        device.map(|device| device.id.clone()),
                        if user.is_empty() {
                            device
                                .map(|device| device.username.clone())
                                .unwrap_or_default()
                        } else {
                            user
                        },
                        listing
                            .map(|listing| listing.os.clone())
                            .unwrap_or_default(),
                    )
                }
            };
            let mut row = serde_json::json!({
                "from_device": self.device_id,
                "target_key": target_key,
                "target_device": target_device,
                "name": entry.name,
                "hostname": hostname,
                "username": username,
                "address": entry.address,
                "os": os,
                "machine_hash": machine_hash,
                "reachable": listing.is_some(),
            });
            if listing.is_some() {
                row["last_ok"] = serde_json::Value::String(now.clone());
                reachable.push(row);
            } else {
                unreachable.push(row);
            }
        }
        (reachable, unreachable, keys)
    }

    /// Tells the account which hosts this installation can reach (see [`Self::device_link_rows`]).
    fn report_device_links(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(access) = relay_access(ctx) else {
            return;
        };
        let (reachable, unreachable, keys) = self.device_link_rows();
        let device_id = self.device_id.clone();
        ctx.spawn(
            async move {
                // Rows that could log in carry `last_ok`; the others keep theirs.
                access.backend.report_device_links(reachable).await?;
                access.backend.report_device_links(unreachable).await?;
                access
                    .backend
                    .remove_other_device_links(&device_id, &keys)
                    .await
            },
            |_, result, _| {
                if let Err(error) = result {
                    log::warn!("Could not report this device's links to the account: {error:#}");
                }
            },
        );
    }

    /// Tells the account's device list how to reach this installation.
    fn report_device(&mut self, ctx: &mut ModelContext<Self>) {
        let Some(access) = relay_access(ctx) else {
            return;
        };
        let device_id = self.device_id.clone();
        ctx.spawn(
            async move {
                let status = local_worker_status().await;
                let record = local_device_record(
                    device_id.clone(),
                    status.machine_hash.clone().unwrap_or_default(),
                )
                .await;
                access
                    .backend
                    .report_device(serde_json::to_value(record)?)
                    .await?;
                // Who attached to sessions here; the rows refer to this device's, which exists
                // now.
                let (rows, keys) = visitor_rows(&device_id, &status.visitors);
                access.backend.report_device_visitors(rows).await?;
                access
                    .backend
                    .remove_other_device_visitors(&device_id, &keys)
                    .await?;
                // The devices the links may refer to: one removed from the account since the
                // list was last read would make the database turn all of them down.
                let device_ids: HashSet<String> = access
                    .backend
                    .devices()
                    .await?
                    .iter()
                    .filter_map(|row| Some(row.get("id")?.as_str()?.to_owned()))
                    .collect();
                anyhow::Ok(device_ids)
            },
            |me, result, ctx| match result {
                Ok(device_ids) => {
                    me.forget_removed_devices(&device_ids, ctx);
                    // Its links refer to its row, which exists now.
                    me.report_device_links(ctx);
                }
                Err(error) => {
                    log::warn!("Could not report this device to the account: {error:#}");
                }
            },
        );
    }

    /// Drops the devices that are no longer in the account, whose ids are not `device_ids`.
    fn forget_removed_devices(
        &mut self,
        device_ids: &HashSet<String>,
        ctx: &mut ModelContext<Self>,
    ) {
        let is_kept = |entry: &HostEntry| match &entry.kind {
            EntryKind::Device(device) => device_ids.contains(&device.id),
            EntryKind::Alias(_) => true,
        };
        if self.entries.iter().all(is_kept) {
            return;
        }
        let entries = self
            .entries
            .iter()
            .filter(|entry| is_kept(entry))
            .cloned()
            .collect();
        self.set_entries(entries, ctx);
        ctx.notify();
    }
}

/// How a discovered device's address is shown: the account and the first reported address.
fn device_address_text(device: &DeviceRecord) -> String {
    let host = device.addresses.first().unwrap_or(&device.name);
    let mut text = if device.username.is_empty() {
        host.clone()
    } else {
        format!("{}@{host}", device.username)
    };
    if device.ssh_port != 22 {
        text = format!("{text}:{}", device.ssh_port);
    }
    text
}

/// What the bundled `ferry-remote status` says of this machine: its machine hash, and who
/// attached to sessions here (rows of its `clients.json`).
#[derive(Default, serde::Deserialize)]
struct LocalWorkerStatus {
    #[serde(default)]
    machine_hash: Option<String>,
    #[serde(default)]
    visitors: Vec<LocalVisitor>,
}

#[derive(serde::Deserialize)]
struct LocalVisitor {
    key: String,
    #[serde(default)]
    device_id: Option<String>,
    #[serde(default)]
    machine_hash: Option<String>,
    #[serde(default)]
    hostname: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    app: String,
    first_seen_unix: i64,
    last_seen_unix: i64,
    #[serde(default)]
    attaches: u64,
}

async fn local_worker_status() -> LocalWorkerStatus {
    let output = command::r#async::Command::new(worker_path())
        .arg("status")
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true)
        .output()
        .await;
    match output {
        Ok(output) if output.status.success() => serde_json::from_slice(&output.stdout)
            .unwrap_or_else(|error| {
                log::warn!("Could not read ferry-remote's status: {error}");
                LocalWorkerStatus::default()
            }),
        Ok(output) => {
            log::warn!(
                "ferry-remote status failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            );
            LocalWorkerStatus::default()
        }
        Err(error) => {
            log::warn!("Could not run ferry-remote: {error}");
            LocalWorkerStatus::default()
        }
    }
}

/// Rows of `device_visitors` for this installation's `device_id`, and their keys.
fn visitor_rows(
    device_id: &str,
    visitors: &[LocalVisitor],
) -> (Vec<serde_json::Value>, Vec<String>) {
    let time = |unix: i64| {
        chrono::DateTime::from_timestamp(unix, 0)
            .unwrap_or_default()
            .to_rfc3339()
    };
    let rows = visitors
        .iter()
        .map(|visitor| {
            serde_json::json!({
                "device": device_id,
                "visitor_key": visitor.key,
                "visitor_device_id": visitor.device_id.clone().unwrap_or_default(),
                "machine_hash": visitor.machine_hash.clone().unwrap_or_default(),
                "hostname": visitor.hostname,
                "username": visitor.username,
                "app": visitor.app,
                "first_seen": time(visitor.first_seen_unix),
                "last_seen": time(visitor.last_seen_unix),
                "attaches": visitor.attaches.min(i32::MAX as u64),
            })
        })
        .collect();
    let keys = visitors.iter().map(|visitor| visitor.key.clone()).collect();
    (rows, keys)
}

async fn local_device_record(id: String, machine_hash: String) -> DeviceRecord {
    let candidates = device::sshd_port_candidates();
    let mut ssh_port = candidates.first().copied().unwrap_or(22);
    let mut ssh_listening = false;
    for port in candidates {
        if is_local_ssh_server(port).await {
            ssh_port = port;
            ssh_listening = true;
            break;
        }
    }
    DeviceRecord {
        id,
        name: device::local_hostname(),
        os: device::local_os().to_owned(),
        username: device::local_username(),
        ssh_port,
        ssh_listening,
        addresses: device::local_addresses()
            .iter()
            .map(ToString::to_string)
            .collect(),
        app_version: ChannelState::app_version()
            .unwrap_or(concat!("v", env!("CARGO_PKG_VERSION")))
            .to_owned(),
        machine_hash,
        last_seen: None,
    }
}

/// Whether an SSH server answers on `port` of this machine: it greets with `SSH-`.
async fn is_local_ssh_server(port: u16) -> bool {
    use futures::AsyncReadExt as _;

    let check = async move {
        let mut stream =
            Async::<TcpStream>::connect(SocketAddr::new(IpAddr::from([127, 0, 0, 1]), port))
                .await
                .ok()?;
        let mut banner = [0u8; 4];
        stream.read_exact(&mut banner).await.ok()?;
        Some(&banner == b"SSH-")
    }
    .boxed();
    match select(check, Timer::after(Duration::from_secs(2))).await {
        Either::Left((is_ssh, _)) => is_ssh.unwrap_or(false),
        Either::Right(_) => false,
    }
}

/// Whether something accepts TCP connections at `address` within `timeout`.
async fn can_reach(address: IpAddr, port: u16, timeout: Duration) -> bool {
    let connect = Async::<TcpStream>::connect(SocketAddr::new(address, port)).boxed();
    match select(connect, Timer::after(timeout)).await {
        Either::Left((result, _)) => result.is_ok(),
        Either::Right(_) => false,
    }
}

/// Checks a host and says what state it is in.
async fn check_host(config_path: &Path, kind: EntryKind, install: bool) -> HostStatus {
    let target = match kind {
        EntryKind::Alias(alias) => Target::Alias(alias),
        EntryKind::Device(device) => {
            let Some(address) = reachable_address(&device).await else {
                return HostStatus::Offline(OfflineReason::NoReachableAddress);
            };
            Target::Address {
                host: address.to_string(),
                user: (!device.username.is_empty()).then_some(device.username),
                port: device.ssh_port,
            }
        }
    };

    let mut command = command::r#async::Command::new(worker_path());
    command
        .args(worker_list_args(config_path, &target, install))
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = command.output().boxed();
    let output = match select(output, Timer::after(PROBE_TIMEOUT)).await {
        Either::Left((Ok(output), _)) => output,
        Either::Left((Err(error), _)) => {
            log::warn!("Could not run ferry-remote: {error}");
            return HostStatus::Offline(OfflineReason::NoLocalWorker);
        }
        Either::Right(_) => {
            return HostStatus::Offline(OfflineReason::Probe {
                failure: ProbeFailure::TimedOut,
                target: Some(target),
            })
        }
    };
    let outcome = probe::parse_outcome(
        output.status.code(),
        &String::from_utf8_lossy(&output.stdout),
        &String::from_utf8_lossy(&output.stderr),
    );
    match outcome {
        Ok(listing) if listing.can_connect() => HostStatus::Online { target, listing },
        Ok(listing) => HostStatus::Offline(OfflineReason::NoWorker {
            os: listing.os,
            arch: listing.arch,
        }),
        Err(failure) => HostStatus::Offline(OfflineReason::Probe {
            failure,
            target: Some(target),
        }),
    }
}

/// Runs the local `ferry-remote` with `args`, saying why it failed if it did.
async fn run_worker_command(args: Vec<String>) -> Result<(), String> {
    let mut command = command::r#async::Command::new(worker_path());
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    let output = command.output().boxed();
    let output = match select(output, Timer::after(PROBE_TIMEOUT)).await {
        Either::Left((Ok(output), _)) => output,
        Either::Left((Err(error), _)) => return Err(error.to_string()),
        Either::Right(_) => return Err(i18n::tr("The host did not answer in time.").to_owned()),
    };
    if output.status.success() {
        return Ok(());
    }
    Err(worker_error_message(
        &String::from_utf8_lossy(&output.stderr),
        output.status.code(),
    ))
}

/// Why `ferry-remote` failed, going by what it wrote to stderr: its last line, without the
/// `ferry-remote: ` it starts its errors with, or else its exit code.
fn worker_error_message(stderr: &str, code: Option<i32>) -> String {
    stderr
        .lines()
        .rev()
        .map(str::trim)
        .find(|line| !line.is_empty())
        .map(|line| line.trim_start_matches("ferry-remote: ").to_owned())
        .unwrap_or_else(|| {
            i18n::tr!(
                "ferry-remote exited with code {code}",
                code = code.unwrap_or(-1)
            )
        })
}

/// The worker's file name: `ferry-remote`, with `.exe` on Windows.
const WORKER_FILE_NAME: &str = if cfg!(windows) {
    "ferry-remote.exe"
} else {
    "ferry-remote"
};

/// The `ferry-remote` that came with this app: next to its binary (also inside the macOS
/// bundle), or else the one on `PATH`.
pub fn worker_path() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(|dir| dir.join(WORKER_FILE_NAME)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PathBuf::from(WORKER_FILE_NAME))
}

/// The best of a device's addresses at which an SSH server answers: tried all at once,
/// preferring the order in which the device listed them.
async fn reachable_address(device: &DeviceRecord) -> Option<IpAddr> {
    let addresses: Vec<IpAddr> = device
        .addresses
        .iter()
        .filter_map(|address| address.parse().ok())
        .filter(device::is_reportable)
        .collect();
    let results = join_all(
        addresses
            .iter()
            .map(|address| can_reach(*address, device.ssh_port, ADDRESS_TIMEOUT)),
    )
    .await;
    addresses
        .into_iter()
        .zip(results)
        .find_map(|(address, reachable)| reachable.then_some(address))
}

fn hostnames_path() -> PathBuf {
    warp_core::paths::data_dir().join("remote_hostnames.json")
}

fn load_hostnames() -> HashMap<String, String> {
    std::fs::read_to_string(hostnames_path())
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

fn save_hostnames(hostnames: &HashMap<String, String>) {
    let path = hostnames_path();
    let result = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|_| {
            std::fs::write(
                &path,
                serde_json::to_string_pretty(hostnames).unwrap_or_default(),
            )
        });
    if let Err(error) = result {
        log::warn!("Could not save {}: {error}", path.display());
    }
}

/// The installation's device id, created on first use. It lives in the data directory, not
/// in `~/.ferry`, so that copying dotfiles to another machine does not copy it.
/// This installation's id in the account's device list, kept in its data directory.
pub fn installation_device_id() -> &'static str {
    static ID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
    ID.get_or_init(|| load_or_create_device_id(&warp_core::paths::data_dir()))
}

pub(crate) fn load_or_create_device_id(data_dir: &Path) -> String {
    let path = data_dir.join("device_id");
    if let Ok(id) = std::fs::read_to_string(&path) {
        let id = id.trim();
        if uuid::Uuid::parse_str(id).is_ok() {
            return id.to_owned();
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    if let Err(error) = std::fs::create_dir_all(data_dir).and_then(|_| std::fs::write(&path, &id)) {
        log::warn!(
            "Could not save the device id to {}: {error}",
            path.display()
        );
    }
    id
}

#[cfg(test)]
#[path = "mod_tests.rs"]
mod tests;
