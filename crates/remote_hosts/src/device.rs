//! What a Ferry installation tells the account's other installations about itself, so that
//! they can reach it over SSH.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

/// The most addresses a device reports.
pub const MAX_ADDRESSES: usize = 16;

/// A device of the signed-in account, as stored in the `devices` table.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceRecord {
    /// Chosen by the installation once and kept in its data directory.
    pub id: String,
    pub name: String,
    pub os: String,
    pub username: String,
    pub ssh_port: u16,
    /// Whether something accepted connections on `ssh_port` when the record was written.
    pub ssh_listening: bool,
    pub addresses: Vec<String>,
    #[serde(default)]
    pub app_version: String,
    /// The hash of the machine's id (see ferry-remote's `identity`), which tells the account's
    /// devices apart from the hosts they reach.
    #[serde(default)]
    pub machine_hash: String,
    /// When the device last reported, as written by the database.
    #[serde(default, skip_serializing)]
    pub last_seen: Option<String>,
}

/// The kind of network an address belongs to, best first for picking one to connect to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum AddressKind {
    /// A private LAN address (10/8, 172.16/12, 192.168/16, fc00::/7).
    Lan,
    /// The 100.64/10 range Tailscale and other overlay networks use.
    Overlay,
    Public,
}

pub fn address_kind(address: &IpAddr) -> AddressKind {
    match address {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            if v4.is_private() {
                AddressKind::Lan
            } else if a == 100 && (64..128).contains(&b) {
                AddressKind::Overlay
            } else {
                AddressKind::Public
            }
        }
        IpAddr::V6(v6) => {
            if (v6.segments()[0] & 0xfe00) == 0xfc00 {
                // Tailscale's IPv6 addresses are unique local addresses too.
                if v6.segments()[0] == 0xfd7a && v6.segments()[1] == 0x115c {
                    AddressKind::Overlay
                } else {
                    AddressKind::Lan
                }
            } else {
                AddressKind::Public
            }
        }
    }
}

/// Whether an address is worth reporting: not loopback, link-local, unspecified or multicast.
pub fn is_reportable(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(v4) => {
            !(v4.is_loopback()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast())
        }
        IpAddr::V6(v6) => {
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (v6.segments()[0] & 0xffc0) == 0xfe80)
        }
    }
}

/// Interface names whose addresses only the machine itself can use, such as container
/// bridges.
#[cfg(unix)]
fn is_local_only_interface(name: &str) -> bool {
    [
        "docker", "br-", "veth", "virbr", "lxc", "lxd", "cni", "flannel", "podman", "vmnet",
    ]
    .iter()
    .any(|prefix| name.starts_with(prefix))
}

/// Orders addresses for reporting: IPv4 before IPv6, then LAN, overlay and public ones.
pub fn sort_addresses(addresses: &mut Vec<IpAddr>) {
    addresses.sort_by_key(|address| (address.is_ipv6(), address_kind(address)));
    addresses.dedup();
    addresses.truncate(MAX_ADDRESSES);
}

/// The machine's addresses that other machines may be able to reach.
pub fn local_addresses() -> Vec<IpAddr> {
    #[cfg(unix)]
    {
        let Ok(interfaces) = nix::ifaddrs::getifaddrs() else {
            return Vec::new();
        };
        let mut addresses: Vec<IpAddr> = interfaces
            .filter(|interface| !is_local_only_interface(&interface.interface_name))
            .filter_map(|interface| {
                let address = interface.address?;
                if let Some(v4) = address.as_sockaddr_in() {
                    Some(IpAddr::V4(std::net::Ipv4Addr::from(v4.ip())))
                } else {
                    address.as_sockaddr_in6().map(|v6| IpAddr::V6(v6.ip()))
                }
            })
            .filter(is_reportable)
            .collect();
        sort_addresses(&mut addresses);
        addresses
    }
    #[cfg(not(unix))]
    {
        Vec::new()
    }
}

/// The machine's name, without a `.local` suffix.
pub fn local_hostname() -> String {
    let name = gethostname::gethostname().to_string_lossy().into_owned();
    name.strip_suffix(".local").unwrap_or(&name).to_owned()
}

/// The account the app runs as.
pub fn local_username() -> String {
    ["USER", "LOGNAME", "USERNAME"]
        .iter()
        .find_map(|var| std::env::var(var).ok().filter(|name| !name.is_empty()))
        .unwrap_or_default()
}

pub fn local_os() -> &'static str {
    match std::env::consts::OS {
        "macos" => "Darwin",
        "linux" => "Linux",
        other => other,
    }
}

/// Ports the machine's SSH server may listen on, most likely first: the `Port` of its
/// configuration, the ports of systemd's `ssh.socket` (which overrides that configuration on
/// recent Ubuntu), and 22. Which one actually answers has to be checked.
pub fn sshd_port_candidates() -> Vec<u16> {
    let mut ports = Vec::new();
    let mut configs = sorted_files("/etc/ssh/sshd_config.d", "conf");
    // Debian and Ubuntu include these files at the top of sshd_config, so they come first.
    configs.push("/etc/ssh/sshd_config".into());
    ports.extend(
        configs
            .iter()
            .filter_map(|path| std::fs::read_to_string(path).ok())
            .find_map(|text| port_in_sshd_config(&text)),
    );
    let mut sockets = vec![
        std::path::PathBuf::from("/usr/lib/systemd/system/ssh.socket"),
        "/lib/systemd/system/ssh.socket".into(),
        "/etc/systemd/system/ssh.socket".into(),
    ];
    sockets.extend(sorted_files("/etc/systemd/system/ssh.socket.d", "conf"));
    let socket_texts: Vec<String> = sockets
        .iter()
        .filter_map(|path| std::fs::read_to_string(path).ok())
        .collect();
    ports.extend(ports_in_socket_units(&socket_texts));
    ports.push(22);
    let mut unique = Vec::new();
    for port in ports {
        if !unique.contains(&port) {
            unique.push(port);
        }
    }
    unique
}

fn sorted_files(dir: &str, extension: &str) -> Vec<std::path::PathBuf> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut paths: Vec<_> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.extension().is_some_and(|ext| ext == extension))
        .collect();
    paths.sort();
    paths
}

/// The ports of the `ListenStream=` lines of systemd socket units read in order, where an
/// empty `ListenStream=` drops the ones before it, as systemd does for drop-in files.
pub(crate) fn ports_in_socket_units(texts: &[String]) -> Vec<u16> {
    let mut ports = Vec::new();
    for text in texts {
        for line in text.lines() {
            let Some(value) = line.trim().strip_prefix("ListenStream=") else {
                continue;
            };
            let value = value.trim();
            if value.is_empty() {
                ports.clear();
            } else if let Some(port) = value.rsplit(':').next().and_then(|p| p.parse().ok()) {
                ports.push(port);
            }
        }
    }
    ports
}

/// The first `Port` of an sshd configuration text, outside any `Match` block.
pub(crate) fn port_in_sshd_config(text: &str) -> Option<u16> {
    for line in text.lines() {
        let line = line.trim();
        let mut words = line
            .split(|c: char| c.is_whitespace() || c == '=')
            .filter(|w| !w.is_empty());
        let Some(keyword) = words.next() else {
            continue;
        };
        if keyword.eq_ignore_ascii_case("match") {
            return None;
        }
        if keyword.eq_ignore_ascii_case("port") {
            if let Some(port) = words.next().and_then(|port| port.parse().ok()) {
                return Some(port);
            }
        }
    }
    None
}

/// Keeps one record per installation, where an installation is a user on a machine.
///
/// A machine reports again under a new id when Ferry's data directory is lost or a test build
/// runs with a scratch one, which would otherwise list the same machine twice. Of records with
/// the same machine and user, the one that reported last is kept, in the place of the first.
/// Records without a machine hash are all kept.
pub fn dedupe_devices(devices: Vec<DeviceRecord>) -> Vec<DeviceRecord> {
    let mut kept: Vec<DeviceRecord> = Vec::with_capacity(devices.len());
    for device in devices {
        let same = (!device.machine_hash.is_empty())
            .then(|| {
                kept.iter_mut().find(|other| {
                    other.machine_hash == device.machine_hash
                        && other.username.eq_ignore_ascii_case(&device.username)
                })
            })
            .flatten();
        match same {
            // Timestamps are written by the database in one format, so they sort as text.
            Some(other) if device.last_seen > other.last_seen => *other = device,
            Some(_) => {}
            None => kept.push(device),
        }
    }
    kept
}

#[cfg(test)]
#[path = "device_tests.rs"]
mod tests;
