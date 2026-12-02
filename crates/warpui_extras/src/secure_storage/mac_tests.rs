use std::fs;
use std::os::unix::fs::PermissionsExt as _;

use super::super::{Error, SecureStorage as _};
use super::SecureStorage;

/// A service name no keychain item has, so that reads fall through to the keychain and find
/// nothing there without asking.
const SERVICE: &str = "dev.ferry.secure-storage-test.0d6f2a";

#[test]
fn values_are_kept_in_files_only_the_user_can_read() {
    let dir = tempfile::tempdir().unwrap();
    let storage = SecureStorage::new_with_path(SERVICE, dir.path().to_owned());

    storage.write_value("User", "{\"token\":\"one\"}").unwrap();
    assert_eq!(storage.read_value("User").unwrap(), "{\"token\":\"one\"}");
    storage.write_value("User", "two").unwrap();
    assert_eq!(storage.read_value("User").unwrap(), "two");

    let storage_dir = dir.path().join("secure-storage");
    let mode = |path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode(storage_dir.clone()), 0o700);
    assert_eq!(mode(storage_dir.join(format!("{SERVICE}-User"))), 0o600);
    // Nothing is left over from writing.
    assert_eq!(fs::read_dir(&storage_dir).unwrap().count(), 1);

    storage.remove_value("User").unwrap();
    assert!(matches!(storage.read_value("User"), Err(Error::NotFound)));
    assert!(matches!(storage.remove_value("User"), Err(Error::NotFound)));
}

#[test]
fn values_are_kept_apart_by_key() {
    let dir = tempfile::tempdir().unwrap();
    let storage = SecureStorage::new_with_path(SERVICE, dir.path().to_owned());
    storage.write_value("a", "1").unwrap();
    storage.write_value("b", "2").unwrap();
    assert_eq!(storage.read_value("a").unwrap(), "1");
    assert_eq!(storage.read_value("b").unwrap(), "2");
}
