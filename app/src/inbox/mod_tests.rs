use super::*;

fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("ferry-inbox-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn line(id: &str, path: &str, received: u64) -> String {
    format!(
        r#"{{"id":"{id}","path":"{path}","name":"{name}","size":3,"host":"devbox","session":"work","note":null,"directory":false,"sent_unix":1,"received_unix":{received}}}"#,
        name = path.rsplit('/').next().unwrap()
    )
}

fn add(dir: &Path, id: &str, path: &str, received: u64) {
    let file = path_in(dir, path);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, b"abc").unwrap();
    let mut index = fs::read_to_string(dir.join(INDEX_FILE)).unwrap_or_default();
    index.push_str(&line(id, path, received));
    index.push('\n');
    fs::write(dir.join(INDEX_FILE), index).unwrap();
}

#[test]
fn the_index_is_read_newest_first_and_each_id_once() {
    let text = [
        line("a", "devbox/work/a.txt", 10),
        "not json".to_owned(),
        line("b", "devbox/work/b.txt", 30),
        line("a", "devbox/work/a (1).txt", 40),
        line("c", "../outside.txt", 50),
        line("d", "/etc/passwd", 60),
    ]
    .join("\n");
    let entries = parse_index(&text);
    let ids: Vec<&str> = entries.iter().map(|entry| entry.id.as_str()).collect();
    assert_eq!(ids, vec!["b", "a"]);
    assert_eq!(entries[1].path, "devbox/work/a.txt");
    assert_eq!(entries[0].source(), "devbox / work");
}

#[test]
fn new_files_count_as_unread_until_seen() {
    let dir = temp_dir("unread");
    add(&dir, "a", "devbox/work/a.txt", 10);
    let mut inbox = Inbox::with_dir(dir.clone());
    // The first read reports nothing as arrived.
    assert_eq!(inbox.reload(), Some(Vec::new()));
    assert_eq!(inbox.unread_count(), 1);
    inbox.seen_unix = 20;
    assert_eq!(inbox.unread_count(), 0);

    // Appending changes the index's length, so it is read again.
    add(&dir, "b", "devbox/work/b.txt", 30);
    let arrived = inbox.reload().unwrap();
    assert_eq!(arrived.len(), 1);
    assert_eq!(arrived[0].id, "b");
    assert_eq!(inbox.unread_count(), 1);
    assert_eq!(inbox.reload(), None);

    // What was seen survives a restart.
    fs::write(dir.join(SEEN_FILE), "30").unwrap();
    let mut again = Inbox::with_dir(dir.clone());
    again.reload();
    assert_eq!(again.unread_count(), 0);
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn files_deleted_outside_ferry_leave_the_list() {
    let dir = temp_dir("deleted");
    add(&dir, "a", "devbox/work/a.txt", 10);
    add(&dir, "b", "devbox/(no session)/b.txt", 20);
    let mut inbox = Inbox::with_dir(dir.clone());
    inbox.reload();
    assert_eq!(inbox.entries().len(), 2);
    fs::remove_file(dir.join("devbox").join("work").join("a.txt")).unwrap();
    assert_eq!(inbox.reload(), Some(Vec::new()));
    let ids: Vec<&str> = inbox
        .entries()
        .iter()
        .map(|entry| entry.id.as_str())
        .collect();
    assert_eq!(ids, vec!["b"]);
    let _ = fs::remove_dir_all(&dir);
}
