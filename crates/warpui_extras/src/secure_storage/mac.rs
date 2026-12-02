//! Implementations of the [`SecureStorage`] service for the macOS platform.

use anyhow::anyhow;
use security_framework::os::macos::keychain::SecKeychain;
use security_framework::os::macos::keychain_item::SecKeychainItem;
use security_framework::os::macos::passwords::SecKeychainItemPassword;

use super::Error;

/// Implementation of the SecureStorage service using macOS Security
/// framework keychains.
///
/// A keychain item lets the app that created it read it without asking: the item's access list
/// holds that app's designated requirement. For an app signed with a certificate, that is its
/// identifier and certificate, which every build of the app meets; for an ad-hoc signed app it
/// is that one build's code hash, which no other build meets, so the user was asked again after
/// every update. Values are therefore kept under a new service name, written by the running
/// build, and a value found only under the old name (written by an ad-hoc build) is moved
/// there, after which later builds read it without asking.
pub struct SecureStorage {
    /// The name of the service under which values are stored.
    service_name: String,
    /// The name values were stored under before; read when a value is not found under
    /// `service_name`, and moved.
    legacy_service_name: String,
}

impl SecureStorage {
    pub fn new(service_name: &str) -> Self {
        Self {
            service_name: format!("{service_name}.v2"),
            legacy_service_name: service_name.to_owned(),
        }
    }
}

impl super::SecureStorage for SecureStorage {
    fn write_value(&self, key: &str, value: &str) -> Result<(), Error> {
        let keychain = SecKeychain::default()?;
        keychain
            .set_generic_password(self.service_name.as_str(), key, value.as_bytes())
            .map_err(Into::into)
    }

    fn read_value(&self, key: &str) -> Result<String, Error> {
        let password = match self.get_password_item(&self.service_name, key) {
            Ok((password, _)) => password,
            Err(_) => {
                // Written by an earlier build: moved under the new name by this one.
                let (password, item) = self.get_password_item(&self.legacy_service_name, key)?;
                let moved = SecKeychain::default().and_then(|keychain| {
                    keychain.set_generic_password(&self.service_name, key, password.as_ref())
                });
                match moved {
                    Ok(()) => item.delete(),
                    Err(err) => log::warn!("Could not move a keychain item: {err}"),
                }
                password
            }
        };
        String::from_utf8(password.as_ref().to_vec())
            .map_err(|err| Error::DecodeError(err.utf8_error()))
    }

    fn remove_value(&self, key: &str) -> Result<(), Error> {
        let mut removed = false;
        for service in [&self.service_name, &self.legacy_service_name] {
            if let Ok((_, item)) = self.get_password_item(service, key) {
                item.delete();
                removed = true;
            }
        }
        if removed {
            Ok(())
        } else {
            Err(Error::NotFound)
        }
    }
}

impl SecureStorage {
    fn get_password_item(
        &self,
        service: &str,
        key: &str,
    ) -> Result<(SecKeychainItemPassword, SecKeychainItem), Error> {
        let keychain = SecKeychain::default()?;
        keychain
            .find_generic_password(service, key)
            .map_err(|_| Error::NotFound)
    }
}

impl From<security_framework::base::Error> for Error {
    fn from(value: security_framework::base::Error) -> Self {
        Error::Unknown(anyhow!(value))
    }
}
