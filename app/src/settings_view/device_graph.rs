//! The device graph of the remote sessions settings: which devices can control which.
//!
//! Three groups, left to right:
//! * devices not signed in to the account that control the account's devices: those that
//!   attached to sessions on them, as their daemons recorded (`device_visitors`);
//! * the account's devices (the `devices` table), with arrows between those that reach each
//!   other;
//! * hosts outside the account that the account's devices reach (`device_links`), merged by
//!   the name the host gives for itself.
//!
//! An arrow from A to B means A can control B: solid when the last check could log in or one
//! did in the last 30 days, dashed otherwise. This module builds the graph and lays it out;
//! the arrows are drawn as an SVG image and the nodes as elements over it.

use std::collections::HashMap;

use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;

/// A row of the `devices` table.
#[derive(Clone, Debug, Deserialize)]
pub struct DeviceRow {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub last_seen: Option<DateTime<Utc>>,
    #[serde(default)]
    pub machine_hash: String,
}

impl DeviceRow {
    /// Whether a machine and login name are this device's.
    fn is(&self, machine_hash: &str, username: &str) -> bool {
        !machine_hash.is_empty()
            && self.machine_hash == machine_hash
            && (username.is_empty() || self.username == username)
    }
}

/// A row of the `device_visitors` table: a client that attached to sessions on `device`.
#[derive(Clone, Debug, Deserialize)]
pub struct VisitorRow {
    pub device: String,
    #[serde(default)]
    pub visitor_device_id: String,
    #[serde(default)]
    pub machine_hash: String,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub app: String,
    pub last_seen: DateTime<Utc>,
    #[serde(default)]
    pub attaches: u64,
}

/// A row of the `device_links` table.
#[derive(Clone, Debug, Deserialize)]
pub struct LinkRow {
    pub from_device: String,
    #[serde(default)]
    pub target_key: String,
    #[serde(default)]
    pub target_device: Option<String>,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub hostname: String,
    #[serde(default)]
    pub address: String,
    #[serde(default)]
    pub os: String,
    #[serde(default)]
    pub reachable: bool,
    #[serde(default)]
    pub last_ok: Option<DateTime<Utc>>,
    #[serde(default)]
    pub machine_hash: String,
    #[serde(default)]
    pub username: String,
}

/// A device counts as online when it reported this recently (it reports every 5 minutes).
const ONLINE_WITHIN_MINUTES: i64 = 15;
/// An arrow is solid when a check logged in this recently.
const WORKED_WITHIN_DAYS: i64 = 30;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Group {
    Left,
    Middle,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub group: Group,
    pub title: String,
    pub subtitle: String,
    /// Known to be up: an account device that reported recently, or a host some device could
    /// log in to at its last check.
    pub online: bool,
    /// This installation.
    pub is_this_device: bool,
    /// The host in this installation's remote hosts panel (`device:<id>` or `host:<alias>`),
    /// when it lists it.
    pub panel_key: Option<String>,
    /// When it was last heard of: an account device's last report, a host's last successful
    /// check, a visitor's last connection.
    pub last_activity: Option<DateTime<Utc>>,
    /// Where it is: a host's address; for a visitor, how many times it connected and whether
    /// with Ferry.
    pub detail: NodeDetail,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub enum NodeDetail {
    #[default]
    None,
    Address(String),
    Visitor {
        attaches: u64,
        ferry: bool,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct Edge {
    pub from: usize,
    pub to: usize,
    /// Logged in at the last check or within [`WORKED_WITHIN_DAYS`].
    pub works: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Graph {
    pub nodes: Vec<Node>,
    pub edges: Vec<Edge>,
}

impl Graph {
    pub fn build(
        devices: &[DeviceRow],
        links: &[LinkRow],
        visitors: &[VisitorRow],
        this_device: &str,
        now: DateTime<Utc>,
    ) -> Self {
        let mut graph = Graph::default();
        let mut device_index = HashMap::new();
        let recent = |time: Option<DateTime<Utc>>| {
            time.is_some_and(|time| now - time < Duration::days(WORKED_WITHIN_DAYS))
        };
        // Devices gone for a month and in no recent link are left out: installations that were
        // removed, or whose data was reset, leave their rows behind.
        let mut active: std::collections::HashSet<&str> = std::collections::HashSet::new();
        for link in links {
            if link.reachable || recent(link.last_ok) {
                active.insert(&link.from_device);
                if let Some(target) = &link.target_device {
                    active.insert(target);
                }
            }
        }
        for visitor in visitors {
            if recent(Some(visitor.last_seen)) {
                active.insert(&visitor.device);
                active.insert(&visitor.visitor_device_id);
            }
        }
        let mut devices: Vec<&DeviceRow> = devices
            .iter()
            .filter(|device| {
                device.id == this_device
                    || recent(device.last_seen)
                    || active.contains(device.id.as_str())
            })
            .collect();
        devices.sort_by_key(|device| (device.id != this_device, device.name.to_lowercase()));
        for device in &devices {
            let online = device.id == this_device
                || device
                    .last_seen
                    .is_some_and(|seen| now - seen < Duration::minutes(ONLINE_WITHIN_MINUTES));
            device_index.insert(device.id.clone(), graph.nodes.len());
            graph.nodes.push(Node {
                group: Group::Middle,
                title: device.name.clone(),
                subtitle: [device.os.as_str(), device.username.as_str()]
                    .into_iter()
                    .filter(|part| !part.is_empty())
                    .collect::<Vec<_>>()
                    .join(" · "),
                online,
                is_this_device: device.id == this_device,
                panel_key: (device.id != this_device).then(|| format!("device:{}", device.id)),
                last_activity: device.last_seen,
                detail: NodeDetail::None,
            });
        }

        let devices_by_machine: Vec<(DeviceRow, usize)> = devices
            .iter()
            .map(|device| ((*device).clone(), device_index[&device.id]))
            .collect();
        let mut host_index: HashMap<String, usize> = HashMap::new();
        let mut edges: HashMap<(usize, usize), bool> = HashMap::new();
        let mut links: Vec<&LinkRow> = links.iter().collect();
        links.sort_by_key(|link| link.name.to_lowercase());
        for link in links {
            let Some(&from) = device_index.get(&link.from_device) else {
                continue;
            };
            let works = link.reachable
                || link
                    .last_ok
                    .is_some_and(|ok| now - ok < Duration::days(WORKED_WITHIN_DAYS));
            let target = link
                .target_device
                .as_ref()
                .and_then(|id| device_index.get(id))
                .copied()
                .or_else(|| {
                    devices_by_machine
                        .iter()
                        .find(|(device, _)| device.is(&link.machine_hash, &link.username))
                        .map(|(_, index)| *index)
                });
            let to = match target {
                Some(to) => to,
                None => {
                    let key = host_key(link);
                    *host_index.entry(key).or_insert_with(|| {
                        graph.nodes.push(Node {
                            group: Group::Right,
                            title: if link.name.is_empty() {
                                link.hostname.clone()
                            } else {
                                link.name.clone()
                            },
                            subtitle: [link.os.as_str(), link.address.as_str()]
                                .into_iter()
                                .filter(|part| !part.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · "),
                            online: false,
                            is_this_device: false,
                            panel_key: None,
                            last_activity: None,
                            detail: if link.address.is_empty() {
                                NodeDetail::None
                            } else {
                                NodeDetail::Address(link.address.clone())
                            },
                        });
                        graph.nodes.len() - 1
                    })
                }
            };
            if from == to {
                continue;
            }
            if graph.nodes[to].group == Group::Right {
                let node = &mut graph.nodes[to];
                node.online |= link.reachable;
                if link.last_ok > node.last_activity {
                    node.last_activity = link.last_ok;
                }
                // This installation opens the host from its own panel.
                if link.from_device == this_device && !link.target_key.is_empty() {
                    node.panel_key = Some(link.target_key.clone());
                }
            }
            let entry = edges.entry((from, to)).or_insert(false);
            *entry |= works;
        }

        // Who connected to the account's devices: one of them, a host they reach (which then
        // points back), or an outside device on the left.
        let mut visitor_index: HashMap<String, usize> = HashMap::new();
        let mut visitors: Vec<&VisitorRow> = visitors.iter().collect();
        visitors.sort_by(|a, b| b.last_seen.cmp(&a.last_seen));
        for visitor in visitors {
            let Some(&to) = device_index.get(&visitor.device) else {
                continue;
            };
            let works = now - visitor.last_seen < Duration::days(WORKED_WITHIN_DAYS);
            let account_device = device_index
                .get(&visitor.visitor_device_id)
                .copied()
                .or_else(|| {
                    devices_by_machine
                        .iter()
                        .find(|(device, _)| device.is(&visitor.machine_hash, &visitor.username))
                        .map(|(_, index)| *index)
                });
            let from = match account_device {
                Some(from) => from,
                None => match host_index.get(&visitor_host_key(visitor)) {
                    Some(&host) => host,
                    None => {
                        let key = format!(
                            "{}:{}",
                            if visitor.machine_hash.is_empty() {
                                visitor.hostname.to_lowercase()
                            } else {
                                visitor.machine_hash.clone()
                            },
                            visitor.username
                        );
                        visitor_index.entry(key.clone()).or_insert_with(|| {
                            graph.nodes.push(Node {
                                group: Group::Left,
                                title: visitor.hostname.clone(),
                                subtitle: [
                                    visitor.username.as_str(),
                                    if visitor.app == "ferry" {
                                        "Ferry"
                                    } else {
                                        "ferry-remote"
                                    },
                                ]
                                .into_iter()
                                .filter(|part| !part.is_empty())
                                .collect::<Vec<_>>()
                                .join(" · "),
                                online: works,
                                is_this_device: false,
                                panel_key: None,
                                last_activity: Some(visitor.last_seen),
                                detail: NodeDetail::Visitor {
                                    attaches: 0,
                                    ferry: visitor.app == "ferry",
                                },
                            });
                            graph.nodes.len() - 1
                        });
                        if let NodeDetail::Visitor { attaches, .. } =
                            &mut graph.nodes[visitor_index[&key]].detail
                        {
                            *attaches += visitor.attaches;
                        }
                        visitor_index[&key]
                    }
                },
            };
            if from == to {
                continue;
            }
            let entry = edges.entry((from, to)).or_insert(false);
            *entry |= works;
        }
        let mut edges: Vec<Edge> = edges
            .into_iter()
            .map(|((from, to), works)| Edge { from, to, works })
            .collect();
        edges.sort_by_key(|edge| (edge.from, edge.to));
        graph.edges = edges;
        graph
    }

    pub fn has_links(&self) -> bool {
        !self.edges.is_empty()
    }
}

/// Hosts seen from several devices are one node: by machine, else by the name the host gave for
/// itself, else by alias and address.
fn host_key(link: &LinkRow) -> String {
    if !link.machine_hash.is_empty() {
        format!("machine:{}", link.machine_hash)
    } else if link.hostname.is_empty() {
        format!(
            "{}@{}",
            link.name.to_lowercase(),
            link.address.to_lowercase()
        )
    } else {
        short_name(&link.hostname)
    }
}

/// The key of the host node a visitor would be, if the account's devices reach it.
fn visitor_host_key(visitor: &VisitorRow) -> String {
    if visitor.machine_hash.is_empty() {
        short_name(&visitor.hostname)
    } else {
        format!("machine:{}", visitor.machine_hash)
    }
}

fn short_name(hostname: &str) -> String {
    hostname
        .split('.')
        .next()
        .unwrap_or(hostname)
        .to_lowercase()
}

/// Where everything goes, in pixels.
#[derive(Clone, Debug, PartialEq)]
pub struct Layout {
    pub width: f32,
    pub height: f32,
    /// The top-left corner of each node, by node index.
    pub positions: Vec<(f32, f32)>,
    /// The left edge of each group's column.
    pub columns: [f32; 3],
}

pub const NODE_WIDTH: f32 = 150.;
pub const NODE_HEIGHT: f32 = 48.;
const ROW_GAP: f32 = 22.;
pub const GROUP_TITLE_HEIGHT: f32 = 34.;
const COLUMN_GAP: f32 = 80.;
const PADDING: f32 = 14.;

impl Layout {
    pub fn of(graph: &Graph) -> Self {
        let columns = [
            PADDING,
            PADDING + NODE_WIDTH + COLUMN_GAP,
            PADDING + 2. * (NODE_WIDTH + COLUMN_GAP),
        ];
        let mut rows = [0usize; 3];
        let mut positions = Vec::with_capacity(graph.nodes.len());
        for node in &graph.nodes {
            let column = match node.group {
                Group::Left => 0,
                Group::Middle => 1,
                Group::Right => 2,
            };
            let y = GROUP_TITLE_HEIGHT + PADDING + rows[column] as f32 * (NODE_HEIGHT + ROW_GAP);
            rows[column] += 1;
            positions.push((columns[column], y));
        }
        let most_rows = rows.into_iter().max().unwrap_or(0).max(1);
        Self {
            width: columns[2] + NODE_WIDTH + PADDING,
            height: GROUP_TITLE_HEIGHT + 2. * PADDING + most_rows as f32 * (NODE_HEIGHT + ROW_GAP)
                - ROW_GAP,
            positions,
            columns,
        }
    }
}

/// The arrows as an SVG image of the layout's size, drawn in `color` (`#rrggbb`).
pub fn edges_svg(graph: &Graph, layout: &Layout, color: &str, muted: &str) -> String {
    let mut svg = format!(
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="{w}" height="{h}" viewBox="0 0 {w} {h}"><defs><marker id="a" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="{color}"/></marker><marker id="m" viewBox="0 0 10 10" refX="9" refY="5" markerWidth="7" markerHeight="7" orient="auto-start-reverse"><path d="M0 0L10 5L0 10z" fill="{muted}"/></marker></defs>"#,
        w = layout.width,
        h = layout.height,
    );
    // Arrows between the account's devices are arcs on the left of their column, nested by
    // how far apart their ends are so that they do not cover each other.
    for edge in &graph.edges {
        let (fx, fy) = layout.positions[edge.from];
        let (tx, ty) = layout.positions[edge.to];
        let from_group = graph.nodes[edge.from].group;
        let to_group = graph.nodes[edge.to].group;
        let (stroke, marker, dash) = if edge.works {
            (color, "a", "")
        } else {
            (muted, "m", r#" stroke-dasharray="5 4""#)
        };
        let path = if from_group == to_group {
            // Downward arrows leave and arrive a little lower than upward ones, and bulge less,
            // so that the two arrows of a pair of devices that reach each other stay apart.
            let down = ty > fy;
            let start_y = fy + NODE_HEIGHT / 2. + if down { 8. } else { -8. };
            let end_y = ty + NODE_HEIGHT / 2. + if down { -8. } else { 8. };
            let reach = 34. + (ty - fy).abs() * 0.3 + if down { 0. } else { 30. };
            format!(
                "M{fx} {start_y} C{c} {start_y} {c} {end_y} {tx} {end_y}",
                c = fx - reach,
            )
        } else {
            // From the facing sides: right to left, or (a host pointing back) left to right.
            let (start, end) = if fx < tx {
                (
                    (fx + NODE_WIDTH, fy + NODE_HEIGHT / 2.),
                    (tx, ty + NODE_HEIGHT / 2.),
                )
            } else {
                // Below the middle, where arrows leaving the node it points to start.
                let low = NODE_HEIGHT / 2. + 12.;
                ((fx, fy + low), (tx + NODE_WIDTH, ty + low))
            };
            let middle = (start.0 + end.0) / 2.;
            format!(
                "M{} {} C{middle} {} {middle} {} {} {}",
                start.0, start.1, start.1, end.1, end.0, end.1
            )
        };
        svg.push_str(&format!(
            r#"<path d="{path}" fill="none" stroke="{stroke}" stroke-width="1.6"{dash} marker-end="url(#{marker})"/>"#
        ));
    }
    svg.push_str("</svg>");
    svg
}

#[cfg(test)]
#[path = "device_graph_tests.rs"]
mod tests;
