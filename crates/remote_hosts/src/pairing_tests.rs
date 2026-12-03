use super::*;

const KEY: &str = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIARtY6Guf729qfD3c/x69lwmHNpnphjmQh+2egmT8JRS ferry-ios-iPhone";

fn temp_home(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferry-pairing-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn key_body_keeps_type_and_data_only() {
    assert_eq!(
        key_body(KEY).as_deref(),
        Some("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIARtY6Guf729qfD3c/x69lwmHNpnphjmQh+2egmT8JRS")
    );
    assert_eq!(key_body("command=\"x\" ssh-ed25519 AAAA"), None);
    assert_eq!(key_body("ssh-ed25519 not*base64"), None);
}

#[test]
fn installs_once_and_removes_by_id() {
    let home = temp_home("install");
    let path = authorized_keys_path(&home);
    fs::create_dir_all(home.join(".ssh")).unwrap();
    fs::write(&path, "ssh-rsa AAAAB3Nza other@host").unwrap();

    install_key(&home, "1234", KEY).unwrap();
    install_key(&home, "1234", KEY).unwrap();
    let text = fs::read_to_string(&path).unwrap();
    assert_eq!(text.lines().count(), 2);
    assert!(text.starts_with("ssh-rsa AAAAB3Nza other@host\n"));
    assert!(text
        .lines()
        .nth(1)
        .unwrap()
        .ends_with(" ferry-pairing:1234"));

    assert!(!remove_key(&home, "999").unwrap());
    assert!(remove_key(&home, "1234").unwrap());
    assert_eq!(
        fs::read_to_string(&path).unwrap(),
        "ssh-rsa AAAAB3Nza other@host\n"
    );

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o600);
    }
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn creates_ssh_dir_and_file() {
    let home = temp_home("create");
    install_key(&home, "abcd", KEY).unwrap();
    assert!(fs::read_to_string(authorized_keys_path(&home))
        .unwrap()
        .contains("ferry-pairing:abcd"));
    let _ = fs::remove_dir_all(&home);
}

#[test]
fn fingerprints_match_ssh_keygen() {
    // `ssh-keygen -lf` on this key prints this fingerprint.
    let dir = temp_home("hostkeys");
    fs::write(dir.join("ssh_host_ed25519_key.pub"), format!("{KEY}\n")).unwrap();
    fs::write(dir.join("ssh_host_ed25519_key"), "private").unwrap();
    let fingerprints = host_key_fingerprints_in(&dir);
    assert_eq!(fingerprints.len(), 1);
    assert_eq!(
        fingerprints[0],
        "SHA256:AiK+hVO8DxFbV6mmIGujFQOsgk2VwEbyB4aWuvox3is"
    );
    let _ = fs::remove_dir_all(&dir);
}
