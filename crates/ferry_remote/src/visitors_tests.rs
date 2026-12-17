use super::*;

fn identity(device: Option<&str>, machine: Option<&str>, host: &str, user: &str) -> ClientIdentity {
    ClientIdentity {
        machine_hash: machine.map(str::to_owned),
        hostname: host.into(),
        username: user.into(),
        app: "cli".into(),
        device_id: device.map(str::to_owned),
        inbox: false,
    }
}

#[test]
fn the_same_visitor_is_updated_not_added_again() {
    let laptop = identity(None, Some("aa"), "laptop", "me");
    let visitors = merge(Vec::new(), &laptop, "main", 100);
    let visitors = merge(visitors, &laptop, "main", 200);
    assert_eq!(visitors.len(), 1);
    assert_eq!(visitors[0].first_seen_unix, 100);
    assert_eq!(visitors[0].last_seen_unix, 200);
    assert_eq!(visitors[0].attaches, 2);
    assert_eq!(visitors[0].key, "machine:aa:me");
}

#[test]
fn visitors_are_told_apart_by_installation_machine_or_host() {
    let mut visitors = Vec::new();
    for (time, who) in [
        identity(Some("d1"), Some("aa"), "laptop", "me"),
        identity(None, Some("aa"), "laptop", "other"),
        identity(None, None, "Box", "me"),
    ]
    .iter()
    .enumerate()
    {
        visitors = merge(visitors, who, "main", time as u64 + 1);
    }
    let keys: Vec<&str> = visitors
        .iter()
        .map(|visitor| visitor.key.as_str())
        .collect();
    // Most recent first.
    assert_eq!(keys, ["host:box:me", "machine:aa:other", "device:d1"]);
}

#[test]
fn old_visitors_are_forgotten() {
    let visitors = merge(
        Vec::new(),
        &identity(None, Some("aa"), "old", "me"),
        "main",
        1,
    );
    let now = 1 + 91 * 24 * 3600;
    let visitors = merge(
        visitors,
        &identity(None, Some("bb"), "new", "me"),
        "main",
        now,
    );
    assert_eq!(visitors.len(), 1);
    assert_eq!(visitors[0].hostname, "new");
}

#[test]
fn remembers_the_sessions_and_whether_it_receives_files() {
    let mut laptop = identity(Some("dev1"), None, "laptop", "me");
    laptop.inbox = true;
    let visitors = merge(Vec::new(), &laptop, "a", 100);
    let visitors = merge(visitors, &laptop, "b", 200);
    let visitors = merge(visitors, &laptop, "a", 300);
    assert!(visitors[0].inbox);
    assert_eq!(
        visitors[0].sessions,
        vec![("a".to_owned(), 300), ("b".to_owned(), 200)]
    );
    laptop.inbox = false;
    let visitors = merge(visitors, &laptop, "a", 400);
    assert!(!visitors[0].inbox);
}
