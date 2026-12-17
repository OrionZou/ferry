//! Which machine and account a client or host is, as far as Ferry's device graph needs to know.
//!
//! A machine is identified by a hash of its operating system's machine id (`/etc/machine-id`,
//! macOS's hardware UUID, Windows's `MachineGuid`); the id itself never leaves the machine.
//! Together with the login name it tells apart the account's devices, which report the same
//! hash, from other machines.

use sha2::{Digest, Sha256};

use crate::protocol::ClientIdentity;

/// The environment variable Ferry sets in its terminals to its installation's id in the
/// account's device list, which clients started there pass on to the hosts they connect to.
pub const DEVICE_ID_VAR: &str = "FERRY_DEVICE_ID";

/// The hash that stands for a machine id: hex, 32 digits.
pub fn hash_machine_id(raw: &str) -> Option<String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return None;
    }
    let digest = Sha256::digest(format!("ferry-machine\0{raw}").as_bytes());
    Some(
        digest[..16]
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
    )
}

/// The hash of this machine's id, when it can be read.
pub fn local_machine_hash() -> Option<String> {
    hash_machine_id(&local_machine_id()?)
}

#[cfg(target_os = "linux")]
fn local_machine_id() -> Option<String> {
    ["/etc/machine-id", "/var/lib/dbus/machine-id"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .filter(|id| !id.trim().is_empty())
}

#[cfg(target_os = "macos")]
fn local_machine_id() -> Option<String> {
    let output = std::process::Command::new("ioreg")
        .args(["-rd1", "-c", "IOPlatformExpertDevice"])
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find(|line| line.contains("\"IOPlatformUUID\""))
        .and_then(|line| line.rsplit('"').nth(1).map(str::to_owned))
}

#[cfg(windows)]
fn local_machine_id() -> Option<String> {
    use std::os::windows::process::CommandExt as _;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let output = std::process::Command::new("reg")
        .args([
            "query",
            r"HKLM\SOFTWARE\Microsoft\Cryptography",
            "/v",
            "MachineGuid",
        ])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .ok()?;
    String::from_utf8_lossy(&output.stdout)
        .lines()
        .find(|line| line.contains("MachineGuid"))
        .and_then(|line| line.split_whitespace().last().map(str::to_owned))
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn local_machine_id() -> Option<String> {
    None
}

/// This account's login name.
pub fn local_username() -> String {
    ["USER", "USERNAME", "LOGNAME"]
        .iter()
        .find_map(|name| std::env::var(name).ok().filter(|value| !value.is_empty()))
        .unwrap_or_default()
}

/// What `hostname` says.
pub fn local_hostname() -> String {
    if let Ok(name) = std::env::var("COMPUTERNAME") {
        if !name.is_empty() {
            return name;
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .map(|output| String::from_utf8_lossy(&output.stdout).trim().to_owned())
        .unwrap_or_default()
}

/// Who this client is, for the host it attaches to. Worked out once per process.
pub fn client_identity() -> ClientIdentity {
    static IDENTITY: std::sync::OnceLock<ClientIdentity> = std::sync::OnceLock::new();
    IDENTITY.get_or_init(identify_client).clone()
}

fn identify_client() -> ClientIdentity {
    let device_id = std::env::var(DEVICE_ID_VAR)
        .ok()
        .filter(|id| !id.trim().is_empty());
    let inbox = device_id
        .as_deref()
        .is_some_and(crate::outbox::is_usable_device_id)
        && crate::inbox::local_dir().is_some();
    ClientIdentity {
        machine_hash: local_machine_hash(),
        hostname: local_hostname(),
        username: local_username(),
        app: if std::env::var_os("FERRY_TERMINAL").is_some() {
            "ferry".to_owned()
        } else {
            "cli".to_owned()
        },
        device_id,
        inbox,
    }
}

#[cfg(test)]
#[path = "identity_tests.rs"]
mod tests;
