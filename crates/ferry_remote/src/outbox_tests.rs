use std::io::BufReader;
use std::thread;

use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("fr-outbox-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn visitor(device: &str, host: &str, inbox: bool, last_seen: u64) -> Visitor {
    Visitor {
        key: format!("device:{device}"),
        device_id: Some(device.to_owned()),
        machine_hash: None,
        hostname: host.to_owned(),
        username: "me".to_owned(),
        app: "ferry".to_owned(),
        first_seen_unix: 1,
        last_seen_unix: last_seen,
        attaches: 1,
        inbox,
        sessions: Vec::new(),
    }
}

fn details(targets: &[&str]) -> Details {
    Details {
        note: None,
        session: Some("work".to_owned()),
        targets: targets.iter().map(|target| (*target).to_owned()).collect(),
    }
}

#[test]
fn names_are_made_usable() {
    assert_eq!(usable_name("report.pdf"), "report.pdf");
    assert_eq!(usable_name("周报.md"), "周报.md");
    assert_eq!(usable_name("../etc/passwd"), "_etc_passwd");
    assert_eq!(usable_name(".bashrc"), "bashrc");
    assert_eq!(usable_name("a:b*c?.txt"), "a_b_c_.txt");
    assert_eq!(usable_name("tab\there"), "tab_here");
    assert_eq!(usable_name(".."), "file");
    assert_eq!(usable_name(""), "file");
    let long = format!("{}.txt", "长".repeat(100));
    let short = usable_name(&long);
    assert!(short.len() <= MAX_NAME_BYTES);
    assert!(short.ends_with(".txt"));
    for name in ["report.pdf", "../etc/passwd", ".bashrc", &long] {
        assert!(
            crate::clipboard::is_valid_name(&usable_name(name)),
            "{name}"
        );
    }
}

#[test]
fn notes_are_cut() {
    assert_eq!(cut_note("short"), "short");
    assert_eq!(cut_note(&"字".repeat(600)).chars().count(), MAX_NOTE_CHARS);
}

#[test]
fn an_item_holds_the_file_as_it_was_sent() {
    let dir = temp_dir("snapshot");
    let source = dir.join("source");
    fs::create_dir_all(&source).unwrap();
    let file = source.join("report.pdf");
    fs::write(&file, b"first").unwrap();
    let outbox = dir.join("outbox");
    let items = queue(&outbox, std::slice::from_ref(&file), &details(&["dev1"])).unwrap();
    fs::write(&file, b"changed afterwards").unwrap();
    assert_eq!(items[0].name, "report.pdf");
    assert_eq!(items[0].size, 5);
    assert_eq!(
        fs::read(outbox.join(&items[0].id).join(DATA_FILE)).unwrap(),
        b"first"
    );
    let waiting = waiting(&outbox);
    assert_eq!(waiting.len(), 1);
    assert!(waiting[0].waits_for("dev1"));
    assert!(!waiting[0].waits_for("dev2"));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn too_large_items_are_refused() {
    let dir = temp_dir("large");
    let file = dir.join("big.bin");
    fs::write(&file, vec![0u8; 100]).unwrap();
    let outbox = dir.join("outbox");
    let error = stage(&outbox, &file, &details(&["dev1"]), 99).unwrap_err();
    assert!(format!("{error:#}").contains("big.bin"), "{error:#}");
    // Nothing is left behind.
    assert_eq!(fs::read_dir(&outbox).map(|dir| dir.count()).unwrap_or(0), 0);
    // A directory archived past the limit is refused too.
    let tree = dir.join("tree");
    fs::create_dir_all(&tree).unwrap();
    fs::write(tree.join("a.bin"), vec![0u8; 4096]).unwrap();
    assert!(stage(&outbox, &tree, &details(&["dev1"]), 1024).is_err());
    assert_eq!(fs::read_dir(&outbox).map(|dir| dir.count()).unwrap_or(0), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn the_queue_limit_refuses_all_or_nothing() {
    let dir = temp_dir("all-or-nothing");
    let small = dir.join("small.txt");
    fs::write(&small, b"small").unwrap();
    let missing = dir.join("missing.txt");
    let outbox = dir.join("outbox");
    let error = queue(&outbox, &[small.clone(), missing], &details(&["dev1"])).unwrap_err();
    assert!(
        format!("{error:#}").contains("nothing was sent"),
        "{error:#}"
    );
    assert!(waiting(&outbox).is_empty());
    assert_eq!(fs::read_dir(&outbox).unwrap().count(), 0);

    // A queue nearly full refuses what does not fit, and keeps what waits.
    let filler = dir.join("filler.bin");
    let filler_size = MAX_QUEUE_BYTES - 10;
    let file = fs::File::create(&filler).unwrap();
    file.set_len(filler_size.min(MAX_ITEM_BYTES)).unwrap();
    drop(file);
    let mut queued = 0;
    while queued + MAX_ITEM_BYTES <= filler_size {
        queue(&outbox, std::slice::from_ref(&filler), &details(&["dev1"])).unwrap();
        queued += MAX_ITEM_BYTES;
    }
    let rest = dir.join("rest.bin");
    let file = fs::File::create(&rest).unwrap();
    file.set_len(filler_size - queued).unwrap();
    drop(file);
    queue(&outbox, std::slice::from_ref(&rest), &details(&["dev1"])).unwrap();
    let before = waiting(&outbox).len();
    fs::write(&small, vec![1u8; 11]).unwrap();
    let error = queue(&outbox, &[small], &details(&["dev1"])).unwrap_err();
    assert!(format!("{error:#}").contains("free"), "{error:#}");
    assert_eq!(waiting(&outbox).len(), before);
    let _ = fs::remove_dir_all(&dir);
}

/// Agents' sandboxes keep programs from writing outside the project: the error says what to do,
/// and only then.
#[cfg(unix)]
#[test]
fn a_blocked_outbox_mentions_sandboxes() {
    use std::os::unix::fs::PermissionsExt;

    // The administrator may write anywhere: nothing to check.
    if unsafe { libc::geteuid() } == 0 {
        return;
    }
    let root = temp_dir("blocked");
    let file = root.join("report.md");
    fs::write(&file, "x").unwrap();
    let locked = root.join("locked");
    fs::create_dir(&locked).unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let error = queue(
        &locked.join("outbox"),
        std::slice::from_ref(&file),
        &details(&["dev1"]),
    )
    .unwrap_err();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    let message = format!("{error:#}");
    assert!(message.contains("nothing was sent"), "{message}");
    assert!(message.contains("outside the sandbox"), "{message}");

    // A file that is missing, or that the sender may not read, is not the sandbox's doing.
    let outbox = root.join("outbox");
    let missing = queue(&outbox, &[root.join("missing")], &details(&["dev1"])).unwrap_err();
    assert!(!format!("{missing:#}").contains("sandbox"), "{missing:#}");
    fs::set_permissions(&file, fs::Permissions::from_mode(0o000)).unwrap();
    let unreadable = queue(&outbox, &[file], &details(&["dev1"])).unwrap_err();
    assert!(
        !format!("{unreadable:#}").contains("sandbox"),
        "{unreadable:#}"
    );
    assert!(waiting(&outbox).is_empty());
    fs::remove_dir_all(&root).unwrap();
}

#[cfg(unix)]
#[test]
fn a_directory_is_archived_without_following_links() {
    let dir = temp_dir("directory");
    let tree = dir.join("results");
    fs::create_dir_all(tree.join("sub")).unwrap();
    fs::write(tree.join("a.txt"), b"a").unwrap();
    fs::write(tree.join("sub").join("b.txt"), b"bb").unwrap();
    fs::write(dir.join("outside.txt"), b"secret").unwrap();
    std::os::unix::fs::symlink(dir.join("outside.txt"), tree.join("link")).unwrap();
    let outbox = dir.join("outbox");
    let items = queue(&outbox, std::slice::from_ref(&tree), &details(&["dev1"])).unwrap();
    let item = &items[0];
    assert_eq!(item.name, "results.tar");
    assert!(item.directory);
    let data = fs::File::open(outbox.join(&item.id).join(DATA_FILE)).unwrap();
    let mut archive = tar::Archive::new(data);
    let mut seen = Vec::new();
    for entry in archive.entries().unwrap() {
        let entry = entry.unwrap();
        let path = entry
            .path()
            .unwrap()
            .to_string_lossy()
            .trim_end_matches('/')
            .to_owned();
        if path == "results/link" {
            assert_eq!(entry.header().entry_type(), tar::EntryType::Symlink);
        }
        seen.push(path);
    }
    seen.sort();
    assert_eq!(
        seen,
        vec![
            "results",
            "results/a.txt",
            "results/link",
            "results/sub",
            "results/sub/b.txt"
        ]
    );
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn choose_targets_by_name_id_or_prefix() {
    let visitors = vec![
        visitor("aaaa1111", "MacBook", true, 10),
        visitor("bbbb2222", "desktop", true, 20),
        visitor("cccc3333", "old", false, 30),
    ];
    let to = |names: &[&str]| -> Vec<String> { names.iter().map(|n| (*n).to_owned()).collect() };
    assert_eq!(
        choose_targets(&visitors, &[], None, &to(&["macbook"])).unwrap(),
        vec!["aaaa1111"]
    );
    assert_eq!(
        choose_targets(&visitors, &[], None, &to(&["bbbb"])).unwrap(),
        vec!["bbbb2222"]
    );
    assert_eq!(
        choose_targets(
            &visitors,
            &[],
            None,
            &to(&["aaaa1111", "desktop", "MacBook"])
        )
        .unwrap(),
        vec!["aaaa1111", "bbbb2222"]
    );
    // Too short a prefix, an unknown name, and a device without an inbox are refused.
    assert!(choose_targets(&visitors, &[], None, &to(&["aaa"])).is_err());
    assert!(choose_targets(&visitors, &[], None, &to(&["phone"])).is_err());
    assert!(choose_targets(&visitors, &[], None, &to(&["old"])).is_err());
}

#[test]
fn choose_targets_refuses_an_ambiguous_name() {
    let visitors = vec![
        visitor("aaaa1111", "laptop", true, 10),
        visitor("bbbb2222", "laptop", true, 20),
    ];
    let error = choose_targets(&visitors, &[], None, &["laptop".to_owned()]).unwrap_err();
    assert!(format!("{error}").contains("several"), "{error}");
}

#[test]
fn choose_targets_defaults_to_the_attached_devices() {
    let visitors = vec![
        visitor("aaaa1111", "MacBook", true, 10),
        visitor("bbbb2222", "desktop", true, 20),
    ];
    let attached = vec!["aaaa1111".to_owned(), "bbbb2222".to_owned()];
    assert_eq!(
        choose_targets(&visitors, &attached, Some("work"), &[]).unwrap(),
        attached
    );
}

#[test]
fn choose_targets_falls_back_to_who_used_the_session_last() {
    let mut mac = visitor("aaaa1111", "MacBook", true, 100);
    mac.sessions = vec![("work".to_owned(), 50)];
    let mut desktop = visitor("bbbb2222", "desktop", true, 200);
    desktop.sessions = vec![("other".to_owned(), 200), ("work".to_owned(), 40)];
    let visitors = vec![mac, desktop];
    assert_eq!(
        choose_targets(&visitors, &[], Some("work"), &[]).unwrap(),
        vec!["aaaa1111"]
    );
    // An unknown session, or none: the device seen last.
    assert_eq!(
        choose_targets(&visitors, &[], Some("new"), &[]).unwrap(),
        vec!["bbbb2222"]
    );
    assert_eq!(
        choose_targets(&visitors, &[], None, &[]).unwrap(),
        vec!["bbbb2222"]
    );
}

#[test]
fn choose_targets_needs_a_device() {
    let visitors = vec![visitor("cccc3333", "old", false, 30)];
    let error = choose_targets(&visitors, &[], Some("work"), &[]).unwrap_err();
    assert!(format!("{error}").contains("attach"), "{error}");
}

#[test]
fn prune_removes_received_and_expired_items() {
    let dir = temp_dir("prune");
    let file = dir.join("a.txt");
    fs::write(&file, b"a").unwrap();
    let outbox = dir.join("outbox");
    let done = queue(&outbox, std::slice::from_ref(&file), &details(&["dev1"])).unwrap();
    let half = queue(
        &outbox,
        std::slice::from_ref(&file),
        &details(&["dev1", "dev2"]),
    )
    .unwrap();
    fs::write(outbox.join(&done[0].id).join("got-dev1"), b"").unwrap();
    fs::write(outbox.join(&half[0].id).join("got-dev1"), b"").unwrap();
    let now = unix_now();
    prune(&outbox, now, KEEP_SECS);
    let left: Vec<String> = waiting(&outbox).into_iter().map(|w| w.item.id).collect();
    assert_eq!(left, vec![half[0].id.clone()]);
    prune(&outbox, now + KEEP_SECS, KEEP_SECS);
    assert!(waiting(&outbox).is_empty());
    let _ = fs::remove_dir_all(&dir);
}

/// Runs a fetch for `device` from `outbox` into `inbox` with both sides over pipes.
fn fetch_over_pipes(outbox: &Path, inbox: &Path, device: &str) -> Vec<crate::inbox::Entry> {
    let (from_host, host_out) = io::pipe().unwrap();
    let (host_in, to_host) = io::pipe().unwrap();
    let outbox = outbox.to_owned();
    let server = thread::spawn(move || {
        let mut input = BufReader::new(host_in);
        let mut output = host_out;
        serve_fetch(&outbox, &mut input, &mut output).unwrap();
    });
    let mut to_host = to_host;
    let mut from_host = BufReader::new(from_host);
    let saved = crate::inbox::fetch(inbox, "devbox", device, &mut to_host, &mut from_host).unwrap();
    drop(to_host);
    server.join().unwrap();
    saved
}

#[test]
fn a_device_fetches_what_waits_for_it_once() {
    let dir = temp_dir("fetch");
    let file = dir.join("周报.md");
    fs::write(&file, "# 本周").unwrap();
    let outbox = dir.join("outbox");
    let inbox = dir.join("inbox");
    let mut with_note = details(&["dev1", "dev2"]);
    with_note.note = Some("weekly".to_owned());
    let items = queue(&outbox, std::slice::from_ref(&file), &with_note).unwrap();

    let saved = fetch_over_pipes(&outbox, &inbox, "dev1");
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].path, "devbox/work/周报.md");
    assert_eq!(saved[0].note.as_deref(), Some("weekly"));
    assert_eq!(
        fs::read_to_string(inbox.join("devbox").join("work").join("周报.md")).unwrap(),
        "# 本周"
    );
    // dev1 has it; dev2 still waits.
    assert!(fetch_over_pipes(&outbox, &inbox, "dev1").is_empty());
    assert!(outbox.join(&items[0].id).exists());
    // Another device is never given it.
    let other = dir.join("other-inbox");
    assert!(fetch_over_pipes(&outbox, &other, "dev3").is_empty());
    // Once dev2 has it too, it is gone from the host.
    let second = dir.join("second-inbox");
    assert_eq!(fetch_over_pipes(&outbox, &second, "dev2").len(), 1);
    assert!(!outbox.join(&items[0].id).exists());
    let _ = fs::remove_dir_all(&dir);
}
