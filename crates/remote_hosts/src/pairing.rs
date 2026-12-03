//! Pairing a phone with this computer: when the user allows a pairing request (see the backend's
//! `device_pairings` table), the phone's public key goes into the user's `authorized_keys`,
//! marked with the request's id so that it can be taken out again when the pairing is undone,
//! and the phone learns this SSH server's host key fingerprints to check it against.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use base64::Engine as _;
use serde::Deserialize;
use sha2::{Digest, Sha256};

/// The comment that marks a key added for a pairing.
const MARKER: &str = "ferry-pairing:";

/// A pairing request as read from the backend.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct PairingRequest {
    pub id: String,
    pub requester_name: String,
    pub public_key: String,
    pub code: String,
    pub status: String,
}

/// The key type and data of an OpenSSH public key line, without options or comment, when it is
/// one of the types phones use.
pub fn key_body(public_key: &str) -> Option<String> {
    let mut words = public_key.split_whitespace();
    let kind = words.next()?;
    let data = words.next()?;
    let known = matches!(
        kind,
        "ssh-ed25519"
            | "ecdsa-sha2-nistp256"
            | "ecdsa-sha2-nistp384"
            | "ecdsa-sha2-nistp521"
            | "ssh-rsa"
    );
    let decodes = base64::engine::general_purpose::STANDARD
        .decode(data)
        .is_ok_and(|blob| !blob.is_empty());
    (known && decodes).then(|| format!("{kind} {data}"))
}

/// The `authorized_keys` line for a pairing: the key and a comment naming the request.
fn line_for(id: &str, public_key: &str) -> Option<String> {
    Some(format!("{} {MARKER}{id}", key_body(public_key)?))
}

/// `~/.ssh/authorized_keys`.
pub fn authorized_keys_path(home: &Path) -> PathBuf {
    home.join(".ssh").join("authorized_keys")
}

/// Adds the pairing's key to `authorized_keys` (creating `~/.ssh` and the file as sshd wants
/// them), unless that key is there already.
pub fn install_key(home: &Path, id: &str, public_key: &str) -> io::Result<()> {
    let line = line_for(id, public_key)
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "not a public key"))?;
    let body = key_body(public_key).unwrap_or_default();
    let dir = home.join(".ssh");
    fs::create_dir_all(&dir)?;
    set_mode(&dir, 0o700)?;
    let path = authorized_keys_path(home);
    let existing = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
        Err(error) => return Err(error),
    };
    if existing
        .lines()
        .any(|existing_line| existing_line.contains(&body))
    {
        return Ok(());
    }
    let mut text = existing;
    if !text.is_empty() && !text.ends_with('\n') {
        text.push('\n');
    }
    text.push_str(&line);
    text.push('\n');
    write_keys(&path, &text)
}

/// Takes the pairing's key out of `authorized_keys`. Returns whether it was there.
pub fn remove_key(home: &Path, id: &str) -> io::Result<bool> {
    let path = authorized_keys_path(home);
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    let marker = format!("{MARKER}{id}");
    let kept: Vec<&str> = text
        .lines()
        .filter(|line| !line.split_whitespace().any(|word| word == marker))
        .collect();
    if kept.len() == text.lines().count() {
        return Ok(false);
    }
    let mut new_text = kept.join("\n");
    if !new_text.is_empty() {
        new_text.push('\n');
    }
    write_keys(&path, &new_text)?;
    Ok(true)
}

fn write_keys(path: &Path, text: &str) -> io::Result<()> {
    let temporary = path.with_extension("ferry-tmp");
    fs::write(&temporary, text)?;
    set_mode(&temporary, 0o600)?;
    fs::rename(&temporary, path)
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;
    fs::set_permissions(path, fs::Permissions::from_mode(mode))
}

#[cfg(not(unix))]
fn set_mode(_path: &Path, _mode: u32) -> io::Result<()> {
    Ok(())
}

/// The SHA256 fingerprint (as `ssh-keygen -l` prints it) of an OpenSSH public key line.
pub fn fingerprint(public_key: &str) -> Option<String> {
    let data = public_key.split_whitespace().nth(1)?;
    let blob = base64::engine::general_purpose::STANDARD
        .decode(data)
        .ok()?;
    let digest = Sha256::digest(&blob);
    Some(format!(
        "SHA256:{}",
        base64::engine::general_purpose::STANDARD_NO_PAD.encode(digest)
    ))
}

/// The fingerprints of this computer's SSH server host keys.
pub fn host_key_fingerprints() -> Vec<String> {
    host_key_fingerprints_in(Path::new("/etc/ssh"))
}

pub(crate) fn host_key_fingerprints_in(dir: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut fingerprints: Vec<String> = entries
        .flatten()
        .filter(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            name.starts_with("ssh_host_") && name.ends_with("_key.pub")
        })
        .filter_map(|entry| fs::read_to_string(entry.path()).ok())
        .filter_map(|text| fingerprint(text.trim()))
        .collect();
    fingerprints.sort();
    fingerprints.dedup();
    fingerprints.truncate(8);
    fingerprints
}

#[cfg(test)]
#[path = "pairing_tests.rs"]
mod tests;
