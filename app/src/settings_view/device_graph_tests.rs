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
    }
}

fn link(from: &str, target: Option<&str>, name: &str, hostname: &str) -> LinkRow {
    LinkRow {
        from_device: from.into(),
        target_device: target.map(str::to_owned),
        name: name.into(),
        hostname: hostname.into(),
        address: String::new(),
        os: String::new(),
        reachable: true,
        last_ok: Some(now()),
    }
}

#[test]
fn account_devices_are_in_the_middle_and_this_one_first() {
    let devices = [device("b", "mac", 1), device("a", "wp", 600)];
    let graph = Graph::build(&devices, &[], "a", now());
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
    let graph = Graph::build(&devices, &links, "a", now());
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
    let graph = Graph::build(&devices, &links, "a", now());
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
    let graph = Graph::build(&devices, &links, "a", now());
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
    let graph = Graph::build(&devices, &links, "a", now());
    let layout = Layout::of(&graph);
    assert_eq!(layout.positions[0].0, layout.columns[1]);
    assert_eq!(layout.positions[2].0, layout.columns[2]);
    assert!(layout.positions[1].1 > layout.positions[0].1);
    let svg = edges_svg(&graph, &layout, "#112233", "#445566");
    assert_eq!(svg.matches("fill=\"none\"").count(), 2);
    assert!(svg.starts_with("<svg "));
}
