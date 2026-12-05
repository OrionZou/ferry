use std::net::IpAddr;

use super::*;

fn ip(text: &str) -> IpAddr {
    text.parse().unwrap()
}

#[test]
fn address_kinds() {
    assert_eq!(address_kind(&ip("192.168.0.5")), AddressKind::Lan);
    assert_eq!(address_kind(&ip("10.1.2.3")), AddressKind::Lan);
    assert_eq!(address_kind(&ip("100.101.102.103")), AddressKind::Overlay);
    assert_eq!(address_kind(&ip("100.200.1.1")), AddressKind::Public);
    assert_eq!(address_kind(&ip("8.8.8.8")), AddressKind::Public);
    assert_eq!(address_kind(&ip("fd7a:115c:a1e0::1")), AddressKind::Overlay);
    assert_eq!(address_kind(&ip("fd00::1")), AddressKind::Lan);
    assert_eq!(address_kind(&ip("2001:db8::1")), AddressKind::Public);
}

#[test]
fn unreachable_addresses_are_not_reported() {
    for address in [
        "127.0.0.1",
        "169.254.1.1",
        "0.0.0.0",
        "::1",
        "fe80::1",
        "ff02::1",
    ] {
        assert!(!is_reportable(&ip(address)), "{address}");
    }
    for address in ["192.168.0.5", "100.64.0.1", "2001:db8::1"] {
        assert!(is_reportable(&ip(address)), "{address}");
    }
}

#[test]
fn addresses_sort_v4_first_then_by_kind() {
    let mut addresses = vec![
        ip("2001:db8::1"),
        ip("100.64.0.1"),
        ip("8.8.8.8"),
        ip("192.168.0.5"),
        ip("100.64.0.1"),
    ];
    sort_addresses(&mut addresses);
    assert_eq!(
        addresses,
        [
            ip("192.168.0.5"),
            ip("100.64.0.1"),
            ip("8.8.8.8"),
            ip("2001:db8::1")
        ]
    );
}

#[cfg(unix)]
#[test]
fn local_only_interfaces() {
    assert!(is_local_only_interface("docker0"));
    assert!(is_local_only_interface("br-1234"));
    assert!(!is_local_only_interface("eth0"));
    assert!(!is_local_only_interface("utun4"));
    assert!(!is_local_only_interface("tailscale0"));
}

#[test]
fn local_machine_facts_are_available() {
    assert!(!local_hostname().is_empty());
    assert!(!local_hostname().ends_with(".local"));
    for address in local_addresses() {
        assert!(is_reportable(&address));
    }
}

#[test]
fn record_round_trips_without_sending_last_seen() {
    let record = DeviceRecord {
        id: "id".into(),
        name: "box".into(),
        os: "Linux".into(),
        username: "me".into(),
        ssh_port: 22,
        ssh_listening: true,
        addresses: vec!["192.168.0.2".into()],
        app_version: "v0.1.0".into(),
        machine_hash: "03bdd797b7f5f109df8d7f0eec1463ac".into(),
        last_seen: Some("2026-11-30T00:00:00Z".into()),
    };
    let json = serde_json::to_value(&record).unwrap();
    assert!(json.get("last_seen").is_none());
    let mut read: DeviceRecord = serde_json::from_value(serde_json::json!({
        "id": "id", "name": "box", "os": "Linux", "username": "me", "ssh_port": 22,
        "ssh_listening": true, "addresses": ["192.168.0.2"], "app_version": "v0.1.0",
        "machine_hash": "03bdd797b7f5f109df8d7f0eec1463ac",
        "last_seen": "2026-11-30T00:00:00Z", "user_id": "u"
    }))
    .unwrap();
    assert_eq!(read, record);
    read.last_seen = None;
    assert_ne!(read, record);
}

#[test]
fn sshd_ports() {
    assert_eq!(
        port_in_sshd_config("# Port 2222\nPort 2200\nPort 22\n"),
        Some(2200)
    );
    assert_eq!(port_in_sshd_config("Port=2022"), Some(2022));
    assert_eq!(port_in_sshd_config("Match User x\n  Port 1\n"), None);
    assert_eq!(port_in_sshd_config("PermitRootLogin no\n"), None);
    assert_eq!(*sshd_port_candidates().last().unwrap(), 22);
}

#[test]
fn socket_unit_ports() {
    let unit = "[Socket]\nListenStream=0.0.0.0:22\nListenStream=[::]:22\n".to_owned();
    let drop_in =
        "[Socket]\nListenStream=\nListenStream=0.0.0.0:1111\nListenStream=[::]:1111\n".to_owned();
    assert_eq!(ports_in_socket_units(std::slice::from_ref(&unit)), [22, 22]);
    assert_eq!(ports_in_socket_units(&[unit, drop_in]), [1111, 1111]);
    assert_eq!(
        ports_in_socket_units(&["ListenStream=2022".to_owned()]),
        [2022]
    );
}

fn record(id: &str, machine: &str, user: &str, last_seen: Option<&str>) -> DeviceRecord {
    DeviceRecord {
        id: id.into(),
        name: "orion-wp".into(),
        os: "linux".into(),
        username: user.into(),
        ssh_port: 22,
        ssh_listening: true,
        addresses: vec![],
        app_version: String::new(),
        machine_hash: machine.into(),
        last_seen: last_seen.map(str::to_owned),
    }
}

#[test]
fn duplicate_installations_keep_the_latest_report() {
    let devices = vec![
        record("old", "m1", "orion", Some("2026-12-03T22:16:00+00:00")),
        record(
            "other-user",
            "m1",
            "root",
            Some("2026-12-01T00:00:00+00:00"),
        ),
        record("new", "m1", "Orion", Some("2026-12-03T22:44:00+00:00")),
        record("never", "m1", "orion", None),
        record("other-machine", "m2", "orion", None),
        record("no-hash-1", "", "orion", None),
        record("no-hash-2", "", "orion", None),
    ];
    let ids: Vec<_> = dedupe_devices(devices)
        .into_iter()
        .map(|device| device.id)
        .collect();
    assert_eq!(
        ids,
        [
            "new",
            "other-user",
            "other-machine",
            "no-hash-1",
            "no-hash-2"
        ]
    );
}
