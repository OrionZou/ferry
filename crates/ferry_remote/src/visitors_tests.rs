use super::*;

fn identity(device: Option<&str>, machine: Option<&str>, host: &str, user: &str) -> ClientIdentity {
    ClientIdentity {
        machine_hash: machine.map(str::to_owned),
        hostname: host.into(),
        username: user.into(),
        app: "cli".into(),
        device_id: device.map(str::to_owned),
    }
}

#[test]
fn the_same_visitor_is_updated_not_added_again() {
    let laptop = identity(None, Some("aa"), "laptop", "me");
    let visitors = merge(Vec::new(), &laptop, 100);
    let visitors = merge(visitors, &laptop, 200);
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
        visitors = merge(visitors, who, time as u64 + 1);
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
    let visitors = merge(Vec::new(), &identity(None, Some("aa"), "old", "me"), 1);
    let now = 1 + 91 * 24 * 3600;
    let visitors = merge(visitors, &identity(None, Some("bb"), "new", "me"), now);
    assert_eq!(visitors.len(), 1);
    assert_eq!(visitors[0].hostname, "new");
}
