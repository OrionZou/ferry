use super::*;

#[test]
fn hashes_are_stable_short_and_hide_the_id() {
    let hash = hash_machine_id("4c4c4544-0042-3510-8051-b4c04f4e4433\n").unwrap();
    assert_eq!(hash.len(), 32);
    assert!(hash.chars().all(|c| c.is_ascii_hexdigit()));
    assert_eq!(
        hash_machine_id("  4c4c4544-0042-3510-8051-b4c04f4e4433 "),
        Some(hash.clone())
    );
    assert!(!hash.contains("4c4c4544"));
    assert_ne!(hash_machine_id("another"), Some(hash));
    assert_eq!(hash_machine_id("  \n"), None);
}

#[cfg(target_os = "linux")]
#[test]
fn this_machine_has_a_hash() {
    assert!(local_machine_hash().is_some());
}
