use std::io::Cursor;

use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fr-inbox-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn item(id: &str, name: &str, data: &[u8], session: Option<&str>) -> Item {
    Item {
        version: 1,
        id: id.to_owned(),
        name: name.to_owned(),
        size: data.len() as u64,
        sha256: Sha256::digest(data)
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect(),
        note: None,
        session: session.map(str::to_owned),
        created_unix: 1,
        directory: false,
        targets: vec!["dev1".to_owned()],
    }
}

fn index_ids(dir: &Path) -> Vec<String> {
    received_ids(dir)
}

#[test]
fn names_do_not_overwrite() {
    let dir = temp_dir("names");
    for (id, data) in [("a", b"one".as_slice()), ("b", b"two"), ("c", b"three")] {
        save(
            &dir,
            "devbox",
            &item(id, "report.pdf", data, Some("work")),
            &mut Cursor::new(data),
        )
        .unwrap();
    }
    let folder = dir.join("devbox").join("work");
    assert_eq!(fs::read(folder.join("report.pdf")).unwrap(), b"one");
    assert_eq!(fs::read(folder.join("report (1).pdf")).unwrap(), b"two");
    assert_eq!(fs::read(folder.join("report (2).pdf")).unwrap(), b"three");
    assert_eq!(index_ids(&dir), vec!["a", "b", "c"]);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn items_without_a_session_and_odd_hosts_get_usable_folders() {
    let dir = temp_dir("folders");
    let entry = save(
        &dir,
        "me@host:22",
        &item("a", "log", b"x", None),
        &mut Cursor::new(b"x"),
    )
    .unwrap();
    assert_eq!(entry.path, format!("me@host_22/{NO_SESSION}/log"));
    assert!(dir.join("me@host_22").join(NO_SESSION).join("log").exists());
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn a_mismatched_file_is_not_kept() {
    let dir = temp_dir("mismatch");
    let mut damaged = item("a", "x.bin", b"good", Some("work"));
    damaged.sha256 = "00".repeat(32);
    assert!(save(&dir, "devbox", &damaged, &mut Cursor::new(b"good")).is_err());
    let short = item("b", "y.bin", b"longer", Some("work"));
    assert!(save(&dir, "devbox", &short, &mut Cursor::new(b"lon")).is_err());
    assert!(index_ids(&dir).is_empty());
    // Nothing but empty folders is left.
    let leftovers: Vec<_> = fs::read_dir(&dir)
        .unwrap()
        .flatten()
        .filter(|entry| entry.path().is_file())
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");
    let _ = fs::remove_dir_all(&dir);
}

#[cfg(unix)]
#[test]
fn saved_files_are_not_executable() {
    use std::os::unix::fs::PermissionsExt as _;
    let dir = temp_dir("mode");
    let entry = save(
        &dir,
        "devbox",
        &item("a", "run.sh", b"#!/bin/sh\n", Some("work")),
        &mut Cursor::new(b"#!/bin/sh\n"),
    )
    .unwrap();
    let mode = fs::metadata(dir.join(&entry.path))
        .unwrap()
        .permissions()
        .mode();
    assert_eq!(mode & 0o111, 0, "{mode:o}");
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn an_item_is_saved_once() {
    let dir = temp_dir("once");
    let data = b"data";
    let offered = item("a", "x.txt", data, Some("work"));
    // The host offers it again, as when the GOT of an earlier fetch was lost.
    let host_says = format!(
        "ITEM {}\nEND\nOK\n",
        serde_json::to_string(&offered).unwrap()
    );
    save(&dir, "devbox", &offered, &mut Cursor::new(data)).unwrap();
    let mut to_host = Vec::new();
    let mut from_host = Cursor::new(host_says.into_bytes());
    let saved = fetch(&dir, "devbox", "dev1", &mut to_host, &mut from_host).unwrap();
    assert!(saved.is_empty());
    let sent = String::from_utf8(to_host).unwrap();
    assert!(!sent.contains("GET"), "{sent}");
    assert!(sent.contains("GOT a"), "{sent}");
    assert_eq!(index_ids(&dir), vec!["a"]);
    let _ = fs::remove_dir_all(&dir);
}
