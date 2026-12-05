use chrono::TimeZone as _;

use super::*;

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 4, 12, 0, 0).unwrap()
}

fn device(id: &str, name: &str, minutes_ago: i64) -> DeviceRow {
    DeviceRow {
        id: id.into(),
        name: name.into(),
        os: "Linux".into(),
        username: "me".into(),
        last_seen: Some(now() - Duration::minutes(minutes_ago)),
        machine_hash: format!("m-{id}"),
    }
}

fn link(from: &str, target: Option<&str>, name: &str, hostname: &str) -> LinkRow {
    LinkRow {
        from_device: from.into(),
        target_key: format!("host:{name}"),
        target_device: target.map(str::to_owned),
        name: name.into(),
        hostname: hostname.into(),
        address: String::new(),
        os: String::new(),
        reachable: true,
        last_ok: Some(now()),
        machine_hash: String::new(),
        username: String::new(),
    }
}

#[test]
fn account_devices_are_in_the_middle_and_this_one_first() {
    let devices = [device("b", "mac", 1), device("a", "wp", 600)];
    let graph = Graph::build(&devices, &[], &[], "a", now());
    assert_eq!(graph.nodes.len(), 2);
    assert!(graph.nodes.iter().all(|node| node.group == Group::Middle));
    assert_eq!(graph.nodes[0].title, "wp");
    assert!(graph.nodes[0].is_this_device);
    // This installation is up even though its record is old; the other reported recently.
    assert!(graph.nodes[0].online);
    assert!(graph.nodes[1].online);
}

#[test]
fn links_between_account_devices_stay_in_the_middle() {
    let devices = [device("a", "wp", 1), device("b", "mac", 1)];
    let links = [
        link("a", Some("b"), "mac", "mac"),
        // A host from the SSH configuration that is the same device.
        link("b", Some("a"), "wp", "wp"),
    ];
    let graph = Graph::build(&devices, &links, &[], "a", now());
    assert_eq!(graph.nodes.len(), 2);
    assert_eq!(
        graph.edges,
        vec![
            Edge {
                from: 0,
                to: 1,
                works: true
            },
            Edge {
                from: 1,
                to: 0,
                works: true
            },
        ]
    );
}

#[test]
fn outside_hosts_go_right_merged_by_their_name() {
    let devices = [device("a", "wp", 1), device("b", "mac", 1)];
    let mut stale = link("b", None, "gpu", "dgx-spark.local");
    stale.reachable = false;
    stale.last_ok = Some(now() - Duration::days(40));
    let links = [link("a", None, "spark", "dgx-spark"), stale];
    let graph = Graph::build(&devices, &links, &[], "a", now());
    assert_eq!(graph.nodes.len(), 3);
    assert_eq!(graph.nodes[2].group, Group::Right);
    assert!(graph.nodes[2].online);
    assert_eq!(
        graph.edges,
        vec![
            Edge {
                from: 0,
                to: 2,
                works: true
            },
            Edge {
                from: 1,
                to: 2,
                works: false
            },
        ]
    );
}

#[test]
fn links_of_unknown_devices_are_left_out() {
    let devices = [device("a", "wp", 1)];
    let links = [link("gone", None, "x", "x")];
    let graph = Graph::build(&devices, &links, &[], "a", now());
    assert_eq!(graph.nodes.len(), 1);
    assert!(!graph.has_links());
}

#[test]
fn layout_puts_groups_in_columns_and_svg_draws_each_edge() {
    let devices = [device("a", "wp", 1), device("b", "mac", 1)];
    let links = [
        link("a", Some("b"), "mac", "mac"),
        link("a", None, "spark", "spark"),
    ];
    let graph = Graph::build(&devices, &links, &[], "a", now());
    let layout = Layout::of(&graph);
    assert_eq!(layout.positions[0].0, layout.columns[1]);
    assert_eq!(layout.positions[2].0, layout.columns[2]);
    assert!(layout.positions[1].1 > layout.positions[0].1);
    let svg = edges_svg(&graph, &layout, "#112233", "#445566");
    assert_eq!(svg.matches("fill=\"none\"").count(), 2);
    assert!(svg.starts_with("<svg "));
}

fn visitor(device: &str, machine: &str, host: &str, days_ago: i64) -> VisitorRow {
    VisitorRow {
        device: device.into(),
        visitor_device_id: String::new(),
        machine_hash: machine.into(),
        hostname: host.into(),
        username: "me".into(),
        app: "cli".into(),
        last_seen: now() - Duration::days(days_ago),
        attaches: 2,
    }
}

#[test]
fn visitors_are_left_unless_known() {
    let devices = [device("a", "wp", 1), device("b", "mac", 1)];
    let mut spark = link("a", None, "spark", "dgx-spark");
    spark.machine_hash = "m-spark".into();
    let links = [spark];
    let mut from_mac = visitor("a", "", "mac", 0);
    from_mac.visitor_device_id = "b".into();
    let visitors = [
        // Another of the account's devices, by its installation.
        from_mac,
        // The same machine as a host the account reaches: it points back from the right.
        visitor("a", "m-spark", "dgx-spark", 1),
        // Unknown: on the left, twice to two devices but one node.
        visitor("a", "m-ci", "ci-runner", 2),
        visitor("b", "m-ci", "ci-runner", 40),
    ];
    let graph = Graph::build(&devices, &links, &visitors, "a", now());
    let groups: Vec<Group> = graph.nodes.iter().map(|node| node.group).collect();
    assert_eq!(
        groups,
        [Group::Middle, Group::Middle, Group::Right, Group::Left]
    );
    assert_eq!(graph.nodes[3].title, "ci-runner");
    assert_eq!(
        graph.edges,
        vec![
            Edge {
                from: 0,
                to: 2,
                works: true
            },
            Edge {
                from: 1,
                to: 0,
                works: true
            },
            Edge {
                from: 2,
                to: 0,
                works: true
            },
            Edge {
                from: 3,
                to: 0,
                works: true
            },
            Edge {
                from: 3,
                to: 1,
                works: false
            },
        ]
    );
}

#[test]
fn hosts_are_account_devices_by_machine() {
    let devices = [device("a", "wp", 1), device("b", "mac", 1)];
    let mut alias = link("a", None, "macbox", "macbook.local");
    alias.machine_hash = "m-b".into();
    alias.username = "me".into();
    let graph = Graph::build(&devices, &[alias], &[], "a", now());
    assert_eq!(graph.nodes.len(), 2);
    assert_eq!(
        graph.edges,
        vec![Edge {
            from: 0,
            to: 1,
            works: true
        }]
    );
}

#[test]
fn devices_gone_for_a_month_are_left_out_unless_linked() {
    let devices = [
        device("a", "wp", 1),
        device("old", "wp", 60 * 24 * 40),
        device("linked", "nas", 60 * 24 * 40),
    ];
    let links = [link("a", Some("linked"), "nas", "nas")];
    let graph = Graph::build(&devices, &links, &[], "a", now());
    let titles: Vec<&str> = graph.nodes.iter().map(|node| node.title.as_str()).collect();
    assert_eq!(titles, ["wp", "nas"]);
}

#[test]
fn nodes_know_their_panel_entry_and_activity() {
    let devices = [device("a", "wp", 1), device("b", "mac", 5)];
    let links = [
        link("a", None, "spark", "dgx-spark"),
        link("b", None, "gpu", "gpu-box"),
    ];
    let visitors = [visitor("a", "m-ci", "ci", 1), visitor("b", "m-ci", "ci", 3)];
    let graph = Graph::build(&devices, &links, &visitors, "a", now());
    // This installation is not in its own panel; the other device is.
    assert_eq!(graph.nodes[0].panel_key, None);
    assert_eq!(graph.nodes[1].panel_key.as_deref(), Some("device:b"));
    // Hosts this installation reaches open in its panel; hosts only others reach do not.
    let spark = graph
        .nodes
        .iter()
        .find(|node| node.title == "spark")
        .unwrap();
    assert_eq!(spark.panel_key.as_deref(), Some("host:spark"));
    assert_eq!(spark.last_activity, Some(now()));
    let gpu = graph.nodes.iter().find(|node| node.title == "gpu").unwrap();
    assert_eq!(gpu.panel_key, None);
    // A visitor seen by two devices is one node with both visits.
    let ci = graph.nodes.iter().find(|node| node.title == "ci").unwrap();
    assert_eq!(
        ci.detail,
        NodeDetail::Visitor {
            attaches: 4,
            ferry: false
        }
    );
    assert_eq!(ci.last_activity, Some(now() - Duration::days(1)));
}
