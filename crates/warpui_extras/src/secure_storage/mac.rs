//! Implementations of the [`SecureStorage`] service for the macOS platform.
//!
//! Values are kept in files only the user can read, in a directory only the user can open.
//!
//! They used to be kept in the login keychain, which asked the user for access after every
//! update: besides an access list, each item there has a partition list, which lets in the apps
//! whose code signature has the same Team ID as the app that created the item. An app signed
//! without an Apple-issued certificate has no Team ID and is let in by the hash of its code
//! instead, which every build changes. A value found only in the keychain is moved into a file
//! on first read (the last time the user is asked) and removed from the keychain.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write as _};
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt as _};
use std::path::PathBuf;

use anyhow::anyhow;
use security_framework::item::{ItemClass, ItemSearchOptions, Reference, SearchResult};
use security_framework::os::macos::keychain::SecKeychain;

use super::Error;

/// The directory, within the one given, that holds the values.
const DIR_NAME: &str = "secure-storage";

pub struct SecureStorage {
    /// The name of the service under which values are stored, used in file names.
    service_name: String,
    /// The directory holding the values.
    dir: PathBuf,
    /// The services under which the keychain held values: the one used last, then the one
    /// before it.
    keychain_services: [String; 2],
}

impl SecureStorage {
    pub fn new_with_path(service_name: &str, dir: PathBuf) -> Self {
        Self {
            service_name: service_name.to_owned(),
            dir: dir.join(DIR_NAME),
            keychain_services: [format!("{service_name}.v2"), service_name.to_owned()],
        }
    }

    fn file(&self, key: &str) -> PathBuf {
        self.dir.join(format!("{}-{key}", self.service_name))
    }

    fn write_file(&self, key: &str, value: &str) -> Result<(), Error> {
        fs::create_dir_all(&self.dir).map_err(unknown)?;
        fs::set_permissions(&self.dir, fs::Permissions::from_mode(0o700)).map_err(unknown)?;
        // Written next to the file and moved over it, so that a value is never half written.
        let path = self.file(key);
        let partial = self.dir.join(format!(
            ".{}-{key}.{}",
            self.service_name,
            std::process::id()
        ));
        let mut file = OpenOptions::new()
            .create(true)
            .truncate(true)
            .write(true)
            .mode(0o600)
            .open(&partial)
            .map_err(unknown)?;
        let written = file
            .set_permissions(fs::Permissions::from_mode(0o600))
            .and_then(|()| file.write_all(value.as_bytes()))
            .and_then(|()| file.sync_all())
            .and_then(|()| fs::rename(&partial, &path));
        if written.is_err() {
            let _ = fs::remove_file(&partial);
        }
        written.map_err(unknown)
    }

    /// Moves a value the keychain holds for `key` into its file.
    fn move_from_keychain(&self, key: &str) -> Result<String, Error> {
        let keychain = SecKeychain::default()?;
        let mut found = None;
        for service in &self.keychain_services {
            if let Ok((password, _)) = keychain.find_generic_password(service, key) {
                found = Some(password);
                break;
            }
        }
        let password = found.ok_or(Error::NotFound)?;
        let value = String::from_utf8(password.as_ref().to_vec())
            .map_err(|err| Error::DecodeError(err.utf8_error()))?;
        match self.write_file(key, &value) {
            Ok(()) => {
                self.remove_from_keychain(key);
            }
            Err(err) => log::warn!("Could not move a value out of the keychain: {err}"),
        }
        Ok(value)
    }

    /// Removes the keychain's items for `key`, without reading them (which could ask the user),
    /// and returns whether there were any.
    fn remove_from_keychain(&self, key: &str) -> bool {
        let mut removed = false;
        for service in &self.keychain_services {
            let Ok(results) = ItemSearchOptions::new()
                .class(ItemClass::generic_password())
                .service(service)
                .account(key)
                .load_refs(true)
                .search()
            else {
                continue;
            };
            for result in results {
                if let SearchResult::Ref(Reference::KeychainItem(item)) = result {
                    item.delete();
                    removed = true;
                }
            }
        }
        removed
    }
}

impl super::SecureStorage for SecureStorage {
    fn write_value(&self, key: &str, value: &str) -> Result<(), Error> {
        self.write_file(key, value)?;
        // A value the keychain still holds would be stale.
        self.remove_from_keychain(key);
        Ok(())
    }

    fn read_value(&self, key: &str) -> Result<String, Error> {
        match fs::read(self.file(key)) {
            Ok(bytes) => {
                String::from_utf8(bytes).map_err(|err| Error::DecodeError(err.utf8_error()))
            }
            Err(err) if err.kind() == ErrorKind::NotFound => self.move_from_keychain(key),
            Err(err) => Err(unknown(err)),
        }
    }

    fn remove_value(&self, key: &str) -> Result<(), Error> {
        let removed_file = match fs::remove_file(self.file(key)) {
            Ok(()) => true,
            Err(err) if err.kind() == ErrorKind::NotFound => false,
            Err(err) => return Err(unknown(err)),
        };
        let removed_item = self.remove_from_keychain(key);
        if removed_file || removed_item {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }
}

fn unknown(err: std::io::Error) -> Error {
    Error::Unknown(anyhow!(err))
}

impl From<security_framework::base::Error> for Error {
    fn from(value: security_framework::base::Error) -> Self {
        Error::Unknown(anyhow!(value))
    }
}

#[cfg(test)]
#[path = "mac_tests.rs"]
mod tests;
